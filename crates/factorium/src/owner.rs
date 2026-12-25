//! The owner's view and hold of the host: the checkout list, the workers,
//! the kit, the accounts, the settings, holds, and the heavy queue's unqueue.
//! The tracker is `issues.rs`; doctor is `doctor.rs` (docs/adr/0001).

use std::collections::BTreeSet;
use std::path::Path;

use factorium_domain::checkout::{
    Add, AddCheckout, Checkout, Checkouts, NameCheckoutRole, NameRole, RemoveCheckout, TurnCheckoutIdle, TurnIdle,
};
use factorium_domain::goal::State as GoalState;
use factorium_domain::issue::{IssueRef, Issues, Status};
use factorium_domain::kit::*;
use factorium_domain::line::{CutsHold, Hold, HoldCuts, HoldLandings, Lines};
use factorium_domain::settings::{
    Declare, DeclareResource, Resource, Set, SetSetting, SetText, SetTextValue, Setting, Text,
};
use factorium_domain::tracker::{self, shown};
use factorium_domain::worker::Workers;
use factorium_domain::{checkout_id, declared, heavy, issue_id, line_id};
use factorium_harness::Harness;
use factum::Uuid;
use serde_json::json;

use crate::{Answer, App, Refusal};

impl App {
    // ---- checkouts ----

    /// Puts a repo on the list. `base` is where promotions land, `proving`
    /// where landings land. The repo needs an `origin` holding `base`; a
    /// proving branch it lacks is made at `base`. `role`, its default role
    /// ([`App::checkout_name_role`]), is checked as an issue's is.
    pub async fn checkout_add(&self, name: &str, path: &Path, base: &str, proving: &str, role: Option<&str>) -> Answer {
        self.role_here(role)?;
        let path =
            std::fs::canonicalize(path).map_err(|e| Refusal::new("no_path", format!("{}: {e}", path.display())))?;
        let git = self.host.git(&path);
        // Both at once, where origin holds both, as it does but the first time.
        if git.fetch_all(&[base, proving]).is_err() {
            let base_tip =
                git.fetch(base).map_err(|e| Refusal::new("no_base", format!("origin has no {base}: {e}")))?;
            if git.fetch(proving).is_err() {
                git.push_requiring(&base_tip, proving, None).map_err(crate::fail("no_proving"))?;
            }
        }
        let add = Add {
            name: name.into(),
            path: path.to_string_lossy().into_owned(),
            base: base.into(),
            proving: proving.into(),
            role: role.map(Into::into),
        };
        self.submit::<AddCheckout>(&add).await?;
        let mut added = json!(add);
        added["role"] = json!(add.role);
        // Its base as just fetched; no warnings where its declaration does
        // not read, which its gate and `checkout show` refuse.
        let base = self.checkout(name).await?.fetched_base();
        let fits = crate::declared_at(&git, &base).map(|d| self.fits(&git, &base, &d)).unwrap_or_default();
        added["warnings"] = json!(declared::fit_findings(name, &fits).collect::<Vec<_>>());
        Ok(added)
    }

    /// `checkout show`: the checkout, and each fit configured at its base's
    /// root as last fetched, with whether its gate runs it (`run`, `in` which
    /// file), runs only its older call (`legacy`), leaves it out (`left_out`,
    /// `why`) or never runs it (`unrun`, `add_to` which file).
    pub async fn checkout_show(&self, name: &str) -> Answer {
        let c = self.checkout(name).await?;
        let (git, base) = (self.host.git(&c.path), c.fetched_base());
        let fits = self.fits(&git, &base, &crate::declared_at(&git, &base)?);
        let mut shown = json!(c);
        shown["fits"] = json!(fits);
        Ok(shown)
    }

    /// `checkout edit --role`/`--no-role`: names `role`, a directory by its
    /// absolute path, as the role a worker of the checkout's issues that
    /// name none starts with from now, or, `None`, none. An issue's own role
    /// wins; a live worker keeps the directory it started in.
    pub async fn checkout_name_role(&self, name: &str, role: Option<&str>) -> Answer {
        self.role_here(role)?;
        self.submit::<NameCheckoutRole>(NameRole { name: name.into(), role: role.map(String::from) }).await?;
        Ok(json!(self.checkout(name).await?))
    }

    /// `checkout edit`: names its role (`Some`) as [`App::checkout_name_role`]
    /// does, then turns its idle work on or off (`Some`) as
    /// [`App::checkout_turn_idle`] does; answers the checkout.
    pub async fn checkout_edit(&self, name: &str, role: Option<Option<&str>>, idle: Option<bool>) -> Answer {
        let mut answer = self.checkout(name).await.map(|c| json!(c));
        if let Some(role) = role {
            answer = self.checkout_name_role(name, role).await;
        }
        if let Some(on) = idle.filter(|_| answer.is_ok()) {
            answer = self.checkout_turn_idle(name, on).await;
        }
        answer
    }

    /// `checkout edit --no-idle`/`--idle`: turns the checkout's idle work
    /// off on this host, or back on. Off, the daemon starts no idle run of
    /// it here, the `tasks_bound` run neither, and files none of its tasks;
    /// `factorium idle` still runs it. The repo's `[idle]` is left as it is.
    async fn checkout_turn_idle(&self, name: &str, on: bool) -> Answer {
        self.submit::<TurnCheckoutIdle>(TurnIdle { name: name.into(), off: !on }).await?;
        Ok(json!(self.checkout(name).await?))
    }

    /// `checkout remove`: takes `name` off the list, stops its heavy queue
    /// entries, kept cut release and live workers (keeping every worktree and
    /// its uncommitted work), unstacks any landings, and answers what was
    /// stopped, what was kept and the `checkout add` command to bring it back.
    pub async fn checkout_remove(&self, name: &str) -> Answer {
        let c = self.state::<Checkouts>(checkout_id(name)).await?;
        self.submit::<RemoveCheckout>(name.to_string()).await?;
        let stopped_heavy = self.stop_checkout_heavy(name).await?;
        let kept_release = self.data().cut_release(name);
        let stopped_release = self.kept_by(&kept_release).is_some();
        self.end_kept(&kept_release).await;
        let mut stopped_workers = Vec::new();
        let why = format!("checkout {name} was removed");
        for w in self.live_workers().await?.into_iter().filter(|w| w.checkout == name) {
            self.end_worker(w.worker, crate::life::End::because(why.clone(), true)).await?;
            stopped_workers.push(json!({
                "worker": w.worker, "issue": format!("{name}#{}", w.number),
                "worktree": w.worktree, "branch": w.branch,
            }));
        }
        if !stopped_workers.is_empty() {
            self.note_halt().await?;
        }
        let open = self.rows(tracker::issues(Some(name), false)).await?;
        let mut worktrees = BTreeSet::new();
        for r in &open {
            if let Some(st) = self.left(&self.issue(name, r.number).await?).await? {
                worktrees.insert(st.worktree);
            }
        }
        let settings = self.settings().await?;
        let mut kept_goals = Vec::new();
        for (n, g) in self.goals().await?.all.iter() {
            if g.kept.dropped.is_none()
                && g.parts.iter().any(|p| p.issue.checkout == name)
                && self.standing(*n, g, &settings).await?.state == GoalState::Open
            {
                kept_goals.push(*n);
            }
        }
        Ok(json!({
            "name": name,
            "removed": true,
            "stopped": {
                "workers": stopped_workers,
                "heavy": stopped_heavy,
                "release": stopped_release,
            },
            "kept": {
                "open_issues": open.len(),
                "worktrees": worktrees.into_iter().collect::<Vec<_>>(),
                "goals": kept_goals,
            },
            "bring_back": bring_back(&c),
        }))
    }

    /// Unqueues and ends every heavy queue entry of checkout `name`, commands before holds.
    async fn stop_checkout_heavy(&self, name: &str) -> Answer<Vec<serde_json::Value>> {
        let mut entries = Vec::new();
        for entry in self.state::<heavy::Heavy>(heavy::queue_id()).await?.entries {
            if self.heavy_of(&entry, name).await? {
                entries.push(entry);
            }
        }
        entries.sort_by_key(|e| e.is_hold());
        let mut stopped = Vec::new();
        for entry in entries {
            self.end_heavy(heavy::End { id: entry.ask.id, ..heavy::End::default() }).await?;
            if let Some(session) = entry.session {
                let end = tokio::task::spawn_blocking(move || factorium_host::end(session));
                end.await.map_err(|e| Refusal::new("internal", e.to_string()))?;
            }
            stopped.push(json!({
                "id": entry.ask.id,
                "what": entry.ask.what,
                "running": entry.started_at.is_some(),
                "ended": entry.session.is_some(),
            }));
        }
        Ok(stopped)
    }

    async fn heavy_of(&self, entry: &heavy::Entry, name: &str) -> Answer<bool> {
        let of_checkout = entry.ask.asker.line().is_some_and(|(c, _)| c == name)
            || matches!(&entry.ask.asker, heavy::Asker::Idle { checkout } if checkout == name);
        if of_checkout {
            return Ok(true);
        }
        match entry.ask.asker.worker() {
            Some(w) => Ok(self.state::<Workers>(w).await?.started.is_some_and(|st| st.checkout == name)),
            None => Ok(false),
        }
    }

    pub async fn checkout_list(&self) -> Answer {
        Ok(shown(&self.rows(tracker::listed()).await?))
    }

    /// The workers, live ones unless `all`: each with the resources it
    /// holds (since, until it declared) and those it waits for. Beside them,
    /// where the watch's sessions run, whether or not one does.
    pub async fn workers(&self, all: bool) -> Answer {
        let mut v = shown(&self.rows(tracker::workers(None, all)).await?);
        let (q, s) = (self.state::<heavy::Heavy>(heavy::queue_id()).await?, self.settings().await?);
        let resources = q.resources(self.now(), s.order(), &s.resources);
        for row in v.as_array_mut().into_iter().flatten() {
            let me = row["worker"].as_str().and_then(|w| w.parse::<Uuid>().ok());
            let mine = |hs: &[heavy::Holding]| hs.iter().any(|h| me.is_some() && h.worker == me);
            let holds: Vec<_> = resources.iter().filter(|r| mine(&r.holders)).collect();
            let waits: Vec<_> = resources.iter().filter(|r| mine(&r.waiting)).collect();
            (row["holds"], row["waits_for"]) = (json!(holds), json!(waits));
            if let Some(me) = me {
                row["urgent"] = json!(self.urgent_worker(me).await?);
            }
        }
        Ok(json!({ "workers": v, "watch": { "dir": self.data().watch().to_string_lossy() } }))
    }

    // ---- the kit and the accounts ----

    /// The kit: its pins. Each engine's command is stablehand's
    /// (`stablehand command show`).
    pub async fn kit(&self) -> Answer {
        let kit = self.state::<Kits>(kit_id()).await?;
        Ok(json!({ "pins": kit.pins }))
    }

    /// Pins a checkout to one harness of the kit, or unpins it.
    pub async fn kit_pin(&self, checkout: &str, harness: Option<&str>) -> Answer {
        self.checkout(checkout).await?;
        harness.map(known).transpose()?;
        self.submit::<PinCheckout>(Pin { checkout: checkout.into(), harness: harness.map(Into::into) }).await?;
        self.kit().await
    }

    // ---- settings and holds ----

    /// The settings, or, given a value, sets one.
    pub async fn settings_set(&self, name: Option<&str>, value: Option<u64>) -> Answer {
        if let (Some(name), Some(value)) = (name, value) {
            self.submit::<SetSetting>(Set { name: name.into(), value }).await?;
        }
        let s = self.settings().await?;
        let shown = |name, value, unit, default, what| json!({ "name": name, "value": value, "unit": unit, "default": default, "what": what });
        let row = |t: Setting| shown(t.name(), json!(s.get(t)), t.unit().name(), json!(t.default()), t.what());
        let text = |t: Text| shown(t.name(), json!(s.text(t)), "text", json!(t.default()), t.what());
        Ok(match name {
            Some(n) if let Some(t) = Text::named(n) => text(t),
            Some(n) => row(Setting::named(n).ok_or_else(|| Refusal::new("no_setting", n))?),
            None => Setting::all().map(row).chain(Text::all().map(text)).collect(),
        })
    }

    /// `settings <name> <value>` as the CLI gives it: a text setting's value
    /// as it is (empty unsets it), any other's as a whole number in its unit.
    pub async fn settings_set_given(&self, name: Option<&str>, value: Option<&str>) -> Answer {
        match (name, value) {
            (Some(n), Some(v)) if Text::named(n).is_some() => {
                self.submit::<SetText>(SetTextValue { name: n.into(), value: v.into() }).await?;
                self.settings_set(Some(n), None).await
            }
            (n, Some(v)) => {
                let value = v.trim().parse::<u64>().map_err(|_| {
                    Refusal::new(
                        "bad_value",
                        format!("`{v}` is no whole number: {} takes one in its unit", n.unwrap_or("a setting")),
                    )
                })?;
                self.settings_set(n, Some(value)).await
            }
            (n, None) => self.settings_set(n, None).await,
        }
    }

    /// Declares the host's named resource `name` (its slots and note), or with `remove` takes it
    /// away; answers every resource declared. With neither, it changes nothing.
    pub async fn resource_declare(&self, name: &str, declared: Option<Resource>, remove: bool) -> Answer {
        if declared.is_some() || remove {
            self.submit::<DeclareResource>(Declare { name: name.into(), resource: declared }).await?;
        }
        Ok(json!({ "resources": self.settings().await?.resources }))
    }

    /// `factorium hold`: holds `checkout`'s landings for `why` (`None` releases them); with
    /// `cuts`, its cuts instead, for issue `by` while it waits for a person, else releases them.
    /// A hold for an issue that does not wait for one is refused: the tick would release it.
    pub async fn hold(&self, checkout: &str, why: Option<&str>, cuts: bool, by: Option<IssueRef>) -> Answer {
        self.checkout(checkout).await?;
        if !cuts {
            self.submit::<HoldLandings>(Hold { checkout: checkout.into(), why: why.map(Into::into) }).await?;
        } else if let Some(on) = by.as_ref().filter(|_| why.is_some())
            && self.issue(&on.checkout, on.number).await?.status != Status::WaitingForHuman
        {
            let why = format!("{on} does not wait for a person, and the next tick would release a hold for it");
            return Err(Refusal::new("not_waiting", why));
        } else {
            let on = by.zip(why.map(String::from));
            self.submit::<HoldCuts>(CutsHold { checkout: checkout.into(), on }).await?;
        }
        let l = self.state::<Lines>(line_id(checkout)).await?;
        Ok(json!({ "checkout": checkout, "held": l.held, "cuts": l.cuts_held }))
    }

    /// Releases `checkout`'s cuts held for an issue that no longer waits for a person (readied,
    /// closed or gone): its cut is owed again from this tick. Whether it released them.
    pub(crate) async fn release_cuts(&self, checkout: &str) -> Answer<bool> {
        let Some(h) = self.state::<Lines>(line_id(checkout)).await?.cuts_held else { return Ok(false) };
        // One never filed reads as a ready one, and releases them too.
        if self.state::<Issues>(issue_id(&h.on.checkout, h.on.number)).await?.status == Status::WaitingForHuman {
            return Ok(false);
        }
        self.submit::<HoldCuts>(CutsHold { checkout: checkout.into(), on: None }).await?;
        Ok(true)
    }

    /// `factorium unqueue`: takes entry `id` off the heavy queue, waiting or
    /// running. A running one's session is ended here, TERM then KILL
    /// (`ended`); one not yet noted, its waiter ends on seeing it gone.
    pub async fn unqueue(&self, id: Uuid) -> Answer {
        let q = self.state::<heavy::Heavy>(heavy::queue_id()).await?;
        let Some(entry) = q.entries.into_iter().find(|e| e.ask.id == id) else {
            return Err(Refusal::new("no_entry", format!("the heavy queue holds no entry {id}")));
        };
        self.end_heavy(heavy::End { id, ..heavy::End::default() }).await?;
        if let Some(session) = entry.session {
            let end = tokio::task::spawn_blocking(move || factorium_host::end(session));
            end.await.map_err(|e| Refusal::new("internal", e.to_string()))?;
        }
        Ok(json!({ "unqueued": entry, "ended": entry.session.is_some() }))
    }
}

/// Refuses `harness` unless it names a harness factorium starts.
fn known(harness: &str) -> Answer<()> {
    if Harness::read(harness).is_some() {
        return Ok(());
    }
    let keys: Vec<&str> = Harness::all().iter().map(|h| h.key()).collect();
    Err(Refusal::new("no_harness", format!("{harness} is none of {}", keys.join(", "))))
}

/// The `checkout add` command that puts `c` back on the list.
fn bring_back(c: &Checkout) -> String {
    let role = c.role.as_deref().map_or(String::new(), |r| format!(" --role {r}"));
    format!("factorium checkout add {} {} --base {} --proving {}{role}", c.name, c.path, c.base, c.proving)
}
