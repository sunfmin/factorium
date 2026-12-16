//! The owner's view and hold of the host: the checkout list, the workers,
//! the kit, the accounts, the settings, holds, and the heavy queue's unqueue.
//! The tracker is `issues.rs`; doctor is `doctor.rs` (docs/adr/0001).

use std::path::Path;

use factorium_domain::checkout::{
    Add, AddCheckout, NameCheckoutRole, NameRole, Named, RemoveCheckout, TurnCheckoutIdle, TurnIdle,
};
use factorium_domain::issue::{IssueRef, Status};
use factorium_domain::kit::*;
use factorium_domain::line::{CutsHold, Hold, HoldCuts, HoldLandings, Lines};
use factorium_domain::line_id;
use factorium_domain::settings::{
    Declare, DeclareResource, Resource, Set, SetSetting, SetText, SetTextValue, Setting, Text,
};
use factorium_domain::tracker::{self, shown};
use factorium_domain::{fits, heavy};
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
        added["warnings"] = json!(fits::findings(name, &fits).collect::<Vec<_>>());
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

    pub async fn checkout_remove(&self, name: &str) -> Answer {
        self.submit::<RemoveCheckout>(Named { name: name.into() }).await?;
        Ok(json!({ "name": name, "removed": true }))
    }

    pub async fn checkout_list(&self) -> Answer {
        Ok(shown(&self.rows(tracker::listed()).await?))
    }

    /// The workers, live ones unless `all`: each with the resources it
    /// holds (since, until it declared) and those it waits for. Beside them,
    /// where the watch's sessions run, whether or not one does.
    pub async fn workers(&self, all: bool) -> Answer {
        let mut v = shown(&self.rows(tracker::workers(None, all)).await?);
        let (q, order) = (self.state::<heavy::Heavy>(heavy::queue_id()).await?, self.settings().await?.order());
        let resources = q.resources(self.now(), order);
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

    /// Holds a checkout's landings, or with `None` releases them.
    pub async fn hold(&self, checkout: &str, why: Option<&str>) -> Answer {
        self.checkout(checkout).await?;
        self.submit::<HoldLandings>(Hold { checkout: checkout.into(), why: why.map(Into::into) }).await?;
        let l = self.state::<Lines>(line_id(checkout)).await?;
        Ok(json!({ "checkout": checkout, "held": l.held, "cuts": l.cuts_held }))
    }

    /// `factorium hold --cuts`: holds `checkout`'s cuts for issue `on`, for `why`, while it
    /// waits for a person; `None` releases them. Refused for an issue that does not wait for
    /// one: the tick would release the hold at once.
    pub async fn hold_cuts(&self, checkout: &str, on: Option<(IssueRef, &str)>) -> Answer {
        self.checkout(checkout).await?;
        if let Some((on, _)) = &on {
            let i = self.issue(&on.checkout, on.number).await?;
            if i.status != Status::WaitingForHuman {
                let why = format!(
                    "{on} does not wait for a person: cuts are held only for an issue only a person can move, and \
                     released once it is readied or closed. Leave {on} to a person first (`issue wait-for-human`), \
                     or let the cut fail and fix it"
                );
                return Err(Refusal::new("not_waiting", why));
            }
        }
        let on = on.map(|(on, why)| (on, why.to_owned()));
        self.submit::<HoldCuts>(CutsHold { checkout: checkout.into(), on }).await?;
        let l = self.state::<Lines>(line_id(checkout)).await?;
        Ok(json!({ "checkout": checkout, "held": l.held, "cuts": l.cuts_held }))
    }

    /// Releases `checkout`'s cuts held for an issue that no longer waits for a person (readied,
    /// closed or gone): its cut is owed again from this tick. Whether it released them.
    pub(crate) async fn release_cuts(&self, checkout: &str) -> Answer<bool> {
        let Some(h) = self.state::<Lines>(line_id(checkout)).await?.cuts_held else { return Ok(false) };
        match self.issue(&h.on.checkout, h.on.number).await {
            Ok(i) if i.status == Status::WaitingForHuman => return Ok(false),
            Err(e) if e.of_store() => return Err(e),
            _ => {}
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
