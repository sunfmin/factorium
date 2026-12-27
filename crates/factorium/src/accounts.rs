//! The engine accounts, as stablehand keeps them (sunfmin/stablehand, its
//! docs/adr/0001): their one home — which there are, how each logs in, and
//! the limits each met. factorium asks it which account one more session
//! starts on (`stablehand pick`, told how many sessions factorium runs on
//! each), what that session is handed of its login (`stablehand credential`), and tells it of
//! a limit a session's screen showed (`stablehand limit`). Each engine starts by the
//! command it keeps (`stablehand command show`). The daemon has it read, each
//! hour, those a start can pick (`stablehand read`), so that its picks judge
//! windows as they are. factorium keeps no account of its own, nor a reading.

use factorium_domain::kit::{Ask, Kits, MoveCommands, Moved, Picked, Refused, Unpicked, kit_id};
use factorium_domain::watch::{Found, Watches, watch_id};
use factorium_domain::worker::Workers;
use factorium_harness::Harness;
use factorium_host::stablehand::{self, Pick};
use serde_json::{Value, json};
use std::collections::BTreeMap;

use crate::beside::{Task, Work};
use crate::life::Starting;
use crate::{Answer, App, Refusal};

/// How long after one round of readings the next is due. Counted from the round's end, each account
/// was last tried an hour ago by then, and stablehand, which reads one at most once an hour, does
/// not answer `waits` to the daemon's own last round.
const READ_AGAIN_MS: i64 = 60 * 60_000;

/// A round of readings, one account after another, beside the ticks: what each came to.
pub(crate) struct Reads(pub(crate) Task<Vec<Value>>);

/// The command each engine starts with: the one stablehand keeps for it
/// (`kept`, `stablehand command show`), else its bare program.
pub(crate) fn engine_commands(kept: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let each = Harness::all().iter().map(|h| (h.key(), kept.get(h.key()).map_or(h.program(), String::as_str)));
    each.map(|(e, c)| (e.to_string(), c.to_string())).collect()
}

/// An account as stablehand keeps it, as far as a session needs it.
pub(crate) struct Shown {
    /// Its engine: a harness's key.
    pub(crate) engine: String,
    /// Why no session may start on it here, if none may.
    pub(crate) unusable: Option<String>,
}

pub(crate) use factorium_host::stablehand::Credential;

/// A stablehand call that failed, as the app refuses it.
fn refusal(f: stablehand::Failed) -> Refusal {
    Refusal::new("stablehand", f.why)
}

impl App {
    /// How many sessions factorium runs on each account now: its live
    /// workers', its watch's, and the one it is about to open for a start under way.
    pub(crate) async fn running(&self) -> Answer<BTreeMap<String, u32>> {
        let mut on = BTreeMap::new();
        for row in self.live_workers().await? {
            let account = self.state::<Workers>(row.worker).await?.started.and_then(|st| st.account);
            *on.entry(account).or_insert(0) += 1;
        }
        if let Some(st) = self.state::<Watches>(watch_id()).await?.session {
            *on.entry(st.account).or_insert(0) += 1;
        }
        for account in self.beside_find::<Box<Starting>, _>(|s| Some(s.pick.account.clone())) {
            *on.entry(account).or_insert(0) += 1;
        }
        Ok(on.into_iter().filter_map(|(a, n)| Some((a?, n))).collect())
    }

    /// What one more session may start on here, `running` sessions running
    /// on each account (`stablehand pick`), its walk narrowed by `ask`.
    pub(crate) fn picked(&self, ask: &Ask, running: &BTreeMap<String, u32>) -> Result<Picked, String> {
        let machine = factorium_harness::account::this_machine()?;
        match self.host.stablehand().pick(&machine, &ask.engines, ask.model.as_deref(), running) {
            Ok(Pick::On { engine, model, account }) => Ok(Picked::On { engine, model, account }),
            Ok(Pick::None { until, why }) => {
                let why = why.into_iter().map(|p| Unpicked { account: p.account, why: p.why });
                Ok(Picked::None { until, why: why.collect() })
            }
            // An order not kept yet is stablehand's answer, not a fault: none starts.
            Err(f) if f.code.as_deref() == Some("no_order") => {
                Ok(Picked::None { until: None, why: vec![Unpicked { account: None, why: f.why }] })
            }
            Err(f) => Err(f.why),
        }
    }

    /// The engines' commands stablehand keeps (`stablehand command show`),
    /// only those with one kept.
    pub(crate) fn kept_commands(&self) -> Answer<BTreeMap<String, String>> {
        self.host.stablehand().commands().map_err(refusal)
    }

    /// The account `name` as stablehand keeps it (`stablehand account
    /// show`), and whether a session may start on it here.
    pub(crate) fn kept_account(&self, name: &str) -> Answer<Shown> {
        let a = self.host.stablehand().account(name).map_err(refusal)?;
        let engine = a.engine;
        let here = factorium_harness::account::this_machine().ok();
        let unusable = if Harness::read(&engine).is_none() {
            Some(format!("its engine `{engine}` is no harness factorium starts"))
        } else if let Some(off) = &a.off {
            Some(format!("it is off ({off})"))
        } else if let Some(m) = a.machine.filter(|m| here.as_deref().is_none_or(|h| !m.eq_ignore_ascii_case(h))) {
            Some(format!("its login is bound to `{m}`, not this machine"))
        } else if !a.logged_in {
            Some(format!("it is not logged in: `stablehand account login {name}`"))
        } else {
            None
        };
        Ok(Shown { engine, unusable })
    }

    /// What a session on `account` is handed of its login (`stablehand
    /// credential --json`): a portable login's variables, or a bound
    /// login's files, each as (where the session's home holds it, the file
    /// in the account's home).
    pub(crate) fn credential(&self, account: &str) -> Answer<Credential> {
        self.host.stablehand().credential(account).map_err(refusal)
    }

    /// Tells stablehand a session on `account` met its limit
    /// (`stablehand limit`): until `resets_at` (ms), else until stablehand
    /// next reads the account, in its `window` (`None`: the whole account).
    /// `Err`: why it could not be told.
    pub(crate) fn report_limit(
        &self,
        account: &str,
        resets_at: Option<i64>,
        window: Option<&str>,
    ) -> Result<(), String> {
        // Rounded up to the second, so the time named is never past.
        let at = resets_at.map(|ms| factorium_domain::when::utc(ms + 999));
        self.host.stablehand().limit(account, at.as_deref(), window).map_err(|f| f.why)
    }

    /// The engine accounts as stablehand's books say now (`stablehand
    /// status`): its `accounts`.
    pub async fn accounts(&self) -> Answer {
        self.host.stablehand().status().map_err(refusal)
    }
}

impl App {
    /// Has stablehand read each account a start can pick, beside the ticks: a round as the daemon
    /// starts, and one [`READ_AGAIN_MS`] after each ended. Answers what a round that ended came
    /// to; one that failed changes no start, and is tried again with the next.
    pub(crate) async fn read_accounts(&self) -> Answer<Vec<Value>> {
        if let Some(Reads(ended)) = self.beside_collect::<Reads>(|_| true).pop() {
            self.memory.lock().unwrap().accounts_read_at = Some(self.now());
            return Ok(ended.result().await.unwrap_or_else(|e| vec![json!({ "error": e.to_string() })]));
        }
        let last = self.memory.lock().unwrap().accounts_read_at;
        if self.beside_any::<Reads>(|_| true) || last.is_some_and(|at| self.now() - at < READ_AGAIN_MS) {
            return Ok(Vec::new());
        }
        let (host, kit) = (self.host.clone(), self.state::<Kits>(kit_id()).await?);
        self.beside_add(Work::AccountsRead(Reads(Task::blocking(move || {
            let stablehand = host.stablehand();
            let read =
                |name: &str| stablehand.read(name).unwrap_or_else(|f| json!({ "account": name, "error": f.why }));
            match stablehand.pickable(&kit.pins.into_values().collect::<Vec<_>>()) {
                Ok(books) => books.iter().map(|b| read(&b.name)).collect(),
                Err(f) => vec![json!({ "error": f.why })],
            }
        }))));
        Ok(Vec::new())
    }

    /// Each account a start can pick whose reading stablehand calls old, or that has none.
    /// Stablehand failing is a finding of its own.
    fn unread_findings(&self, pinned: &[String]) -> impl Iterator<Item = Found> {
        let books = self.host.stablehand().pickable(pinned).unwrap_or_default();
        books.into_iter().filter(|b| !b.fresh).map(|b| {
            let name = b.name;
            let age = b.age.map_or("never read".into(), |age| format!("last read {age} ago"));
            let fix = match b.failed {
                Some(why) => format!("its last reading failed; do what stablehand says of it: {why}"),
                None => format!("the daemon has it read each hour; if this stands, run `stablehand read {name}`"),
            };
            Found::new(
                format!("account:{name}:unread"),
                format!("the engine account {name} was {age}: stablehand picks it without knowing its usage windows"),
                format!("{fix}. The finding goes once it is read"),
            )
        })
    }

    /// Stablehand as a start asks it, the accounts it has not read for over a day, then kit
    /// commands it refused and still lacks.
    pub(crate) async fn account_findings(&self) -> Answer<Vec<Found>> {
        let mut f = Vec::new();
        let since = self.now();
        let kit = self.state::<Kits>(kit_id()).await?;
        let found = self.host.programs().found("stablehand");
        let failure = if found {
            let running = self.running().await?;
            let kept = self.kept_commands().map_err(|r| r.message);
            kept.and_then(|_| self.picked(&Ask::default(), &running)).err()
        } else {
            Some("`stablehand` is not found on the PATH".into())
        };
        if let Some(why) = failure {
            let fix = match found {
                false => "install it: `brew install sunfmin/tap/stablehand`; the next tick asks it again".to_string(),
                true => format!("do what its answer says ({why}); the next tick asks it again"),
            };
            let what = format!(
                "stablehand cannot say which account a session starts on, so no worker of the kit starts: {why}"
            );
            // Missing as an install runs, the watch has nothing to do for it.
            let quiet = self.host.brew().installed_over(since, &why).is_some();
            f.push(Found { quiet, ..Found::new("stablehand".into(), what, &fix) });
        } else {
            f.extend(self.unread_findings(&kit.pins.values().cloned().collect::<Vec<_>>()));
        }
        let kept = self.kept_commands().unwrap_or_default();
        for (engine, Refused { command, why }) in kit.refused.iter().filter(|(e, _)| !kept.contains_key(*e)) {
            f.push(Found::new(
                format!("kit:unmoved:{engine}"),
                format!(
                    "the kit's command for {engine}, `{command}`, was not moved to stablehand, which refused it: {why}; \
                     {engine} starts on its bare program"
                ),
                format!("keep a command for it that stablehand takes: `stablehand command set '{engine}=<command>'`"),
            ));
        }
        Ok(f)
    }

    /// Moves the kit's commands to stablehand, once (factorium#306): each
    /// set there (`stablehand command set`) unless it keeps one for that
    /// engine already, then dropped from the kit; one it refuses
    /// (`bad_command`) is kept for doctor. Nothing moves while stablehand
    /// cannot be asked: the next start of the daemon tries again.
    pub(crate) async fn move_commands(&self) -> Answer {
        let kit = self.state::<Kits>(kit_id()).await?;
        if kit.commands.is_empty() || !self.host.programs().found("stablehand") {
            return Ok(json!(null));
        }
        let Ok(kept) = self.kept_commands() else { return Ok(json!(null)) };
        let (mut moved, mut refused) = (Vec::new(), BTreeMap::new());
        for (engine, command) in kit.commands.iter().filter(|(e, _)| !kept.contains_key(*e)) {
            match self.host.stablehand().set_command(engine, command) {
                Ok(()) => moved.push(engine.clone()),
                Err(f) if f.code.as_deref() == Some("bad_command") => {
                    refused.insert(engine.clone(), Refused { command: command.clone(), why: f.why });
                }
                Err(_) => return Ok(json!(null)),
            }
        }
        self.submit::<MoveCommands>(Moved { refused: refused.clone() }).await?;
        Ok(json!({ "moved": moved, "refused": refused }))
    }
}
