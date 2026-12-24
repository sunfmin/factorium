//! The engine accounts and limits kept by stablehand.

use factorium_host::fork::Alone as _;
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

use factorium::host::{Clock, Said, SessionRan};
use serde_json::{Value, json};

use super::{During, FakeHost, StandIn};

/// stablehand as a scenario has it: its register of engine accounts and the
/// limits sessions reported, answering as stablehand does what factorium
/// asks (`pick`, `env`, `limit`, `read`, `status`, `account show`), and what a case
/// sets up with (`account add`, `account login`, `order set`). It reads no engine: a
/// reading comes out as its account says ([`FakeAccount::engine_says`]) and books no
/// windows, so a pick is by name of those that can take one more session.
#[derive(Default)]
pub struct FakeStablehand {
    /// Before each pick, between the read and the take.
    pub during: Option<Box<dyn FnMut() + Send>>,
    /// Each account, by name.
    pub accounts: BTreeMap<String, FakeAccount>,
    /// Each account a session met the limit of → until when (ms); `None`:
    /// until its next reading.
    pub limits: BTreeMap<String, Option<i64>>,
    /// The time and window of each limit reported by a session.
    reported: BTreeMap<String, (String, Option<String>)>,
    /// A fault every command answers, as stablehand does one it cannot read
    /// its books through (`fault`, exit 1).
    pub fault: Option<String>,
    /// The order `pick` walks (`order set`): each engine, and its models
    /// (none: the engine's own), highest first.
    pub order: Vec<(String, Vec<String>)>,
    /// Each engine's command kept (`command set`), as `command show` answers.
    pub commands: BTreeMap<String, String>,
    /// `limit` is refused as books it cannot write are (`limit-refused`).
    pub limit_refused: bool,
    /// A fault `command set` alone answers, as stablehand does one it
    /// cannot write its books through (`fault`, exit 1); its other
    /// commands answer as ever.
    pub set_fault: Option<String>,
    /// Before the next `read` answers.
    pub during_read: During,
    /// The account whose `read` never ends: its caller ends it at its limit, nothing booked.
    pub hung: Option<String>,
}

/// stablehand reads an account at most once in this (ms) ...
const READ_AGAIN: i64 = 3_600_000;
/// ... and calls its reading `old` past this.
const DAY: i64 = 24 * READ_AGAIN;
/// When an account a scenario makes was last read: just now, whenever it is asked, so that
/// only a scenario about readings has an old one.
const JUST_READ: i64 = i64::MAX;

/// The failures the stand-in stablehand answers when asked (truefit.toml's
/// stablehand `faults`, named by `TRUEFIT_FAULT` to `standin fake`), each as
/// stablehand 0.1.17 answers it: `limit-refused`, every `limit` refused
/// (`fault`, exit 1), as one whose books it may not write.
pub const STABLEHAND_FAULTS: [&str; 1] = ["limit-refused"];

/// An account as stablehand keeps it.
#[derive(Clone, Debug, Default)]
pub struct FakeAccount {
    pub engine: String,
    /// The machine its bound login lives on; `None`: a portable login.
    pub machine: Option<String>,
    pub home: Option<String>,
    pub sessions: Option<u32>,
    pub off: bool,
    /// A portable login's: whether its token command prints a token. A
    /// bound one is logged in when its home holds its login file.
    pub logged_in: bool,
    /// A portable login's token, as its token command prints it.
    pub token: Option<String>,
    /// When its newest reading was, and its last try (ms).
    pub read_at: Option<i64>,
    pub tried_at: Option<i64>,
    /// Why its last try failed, if it did.
    pub failed: Option<String>,
    /// What its engine answers a reading but its windows: the outcome (`failed` or
    /// `refused`), and why, with the fix.
    pub engine_says: Option<(&'static str, String)>,
}

impl FakeAccount {
    /// Whether it is logged in here: a bound login, by its login file in its
    /// home on this machine; a portable one, by its token.
    fn logged_in_here(&self) -> bool {
        match (&self.machine, &self.home, engine_vars(&self.engine)) {
            (Some(m), Some(home), Some((_, _, file))) => {
                *m == stablehand_machine() && Path::new(home).join(file).exists()
            }
            (Some(_), ..) => false,
            (None, ..) => self.logged_in && self.token.is_some(),
        }
    }
}

/// The variable each engine's bound login reads for its home, the one its
/// token goes in, and its login file in its home, as `stablehand credential
/// --help` lists them.
fn engine_vars(engine: &str) -> Option<(&'static str, Option<&'static str>, &'static str)> {
    Some(match engine {
        "claude-code" => ("CLAUDE_CONFIG_DIR", Some("CLAUDE_CODE_OAUTH_TOKEN"), ".credentials.json"),
        "codex" => ("CODEX_HOME", None, "auth.json"),
        "pi" => ("PI_CODING_AGENT_DIR", None, "auth.json"),
        "kimi" => ("KIMI_CODE_HOME", None, "credentials/kimi-code.json"),
        "agy" => ("HOME", None, ".gemini/antigravity-cli/antigravity-oauth-token"),
        "grok" => ("GROK_HOME", None, "auth.json"),
        "dsh" => ("DSH_HOME", None, ".credentials.yaml"),
        _ => return None,
    })
}

/// This machine as stablehand names it: `$STABLEHAND_MACHINE`, else
/// `hostname -s`. Read once a run: each login a stand-in checks asks it.
fn stablehand_machine() -> String {
    static MACHINE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    MACHINE
        .get_or_init(|| {
            std::env::var("STABLEHAND_MACHINE").unwrap_or_else(|_| {
                let out = Command::new("hostname").arg("-s").output_alone().unwrap();
                String::from_utf8(out.stdout).unwrap().trim().to_string()
            })
        })
        .clone()
}

impl FakeStablehand {
    /// Sets, or clears, the failure `name` (one of [`STABLEHAND_FAULTS`]).
    pub fn fault(&mut self, name: &str, on: bool) {
        match name {
            "limit-refused" => self.limit_refused = on,
            _ => panic!("no stablehand fault {name}: {STABLEHAND_FAULTS:?}"),
        }
    }

    /// A portable account `name` of `engine`, logged in with `token`.
    pub fn portable(&mut self, name: &str, engine: &str, token: &str) {
        let sessions = (engine == "claude-code").then_some(2);
        let account = FakeAccount {
            engine: engine.into(),
            sessions,
            logged_in: true,
            token: Some(token.into()),
            read_at: Some(JUST_READ),
            ..FakeAccount::default()
        };
        self.accounts.insert(name.into(), account);
    }

    /// An account `name` of `engine` whose login is bound to `machine`,
    /// its home `home`, logged in there.
    pub fn bound(&mut self, name: &str, engine: &str, machine: &str, home: &Path) {
        // Logged in: its login file is in its home, where it can be.
        if let Some((_, _, file)) = engine_vars(engine) {
            let login = home.join(file);
            let _ = login.parent().map(std::fs::create_dir_all);
            let _ = std::fs::write(login, "{}");
        }
        let home = Some(home.display().to_string());
        let sessions = (engine == "claude-code").then_some(2);
        let account = FakeAccount {
            engine: engine.into(),
            machine: Some(machine.into()),
            home,
            sessions,
            read_at: Some(JUST_READ),
            ..FakeAccount::default()
        };
        self.accounts.insert(name.into(), account);
    }

    /// The order `pick` walks, as `order set` takes it: each
    /// `<engine>[@<model>[,<model>…]]`, highest first.
    pub fn order(&mut self, ranks: &[&str]) {
        self.order = ranks
            .iter()
            .map(|r| match r.split_once('@') {
                Some((e, models)) => (e.to_string(), models.split(',').map(String::from).collect()),
                None => (r.to_string(), Vec::new()),
            })
            .collect();
    }

    /// An account named `engine`, of that engine, logged in, taking any
    /// number of sessions: bound to this machine, its home `home`.
    /// Claude Code's is portable, its token `sk-own`: its sessions keep
    /// the host user's home.
    pub fn own(&mut self, engine: &str, home: &Path) {
        match engine {
            "claude-code" => self.portable(engine, engine, "sk-own"),
            _ => self.bound(engine, engine, &stablehand_machine(), home),
        }
        self.accounts.get_mut(engine).unwrap().sessions = None;
    }

    /// A reading of `name`: a limit that waited for one lifts.
    pub fn read(&mut self, name: &str) {
        if self.limits.get(name) == Some(&None) {
            self.limits.remove(name);
        }
    }

    /// `read <name>`, as stablehand answers one its engine gives a reading, or does not:
    /// booked, unless it `waits` or its credential was refused before.
    fn read_answer(&mut self, name: &str, now: i64) -> Value {
        let a = self.accounts.get_mut(name).unwrap();
        let next = a.tried_at.map(|at| at + READ_AGAIN).filter(|next| *next > now);
        let refuses = matches!(a.engine_says, Some(("refused", _)));
        let mut read = json!({ "account": name, "windows": [], "balances": [] });
        if let Some(next) = next.filter(|_| !refuses) {
            read["outcome"] = json!("waits");
            read["next_at"] = json!(factorium_domain::when::utc(next));
            return json!({ "reads": [read] });
        }
        a.tried_at = Some(now);
        a.failed = a.engine_says.as_ref().map(|(_, why)| why.clone());
        if let Some((outcome, why)) = &a.engine_says {
            read["outcome"] = json!(outcome);
            read["error"] = json!(why);
        } else {
            a.read_at = a.read_at.max(Some(now));
            read["outcome"] = json!("read");
            read["read_by"] = Value::Null;
            read["spent_turn"] = json!(false);
            self.read(name);
        }
        json!({ "reads": [read] })
    }

    pub fn answer(&mut self, args: &[&str], now: i64) -> Said {
        if let Some(fault) = &self.fault {
            return Said { ok: false, out: json!({ "error": fault, "code": "fault" }).to_string(), err: String::new() };
        }
        let ok = |out: Value| Said { ok: true, out: out.to_string(), err: String::new() };
        let refused = |code: &str, error: String| Said {
            ok: false,
            out: json!({ "error": error, "code": code }).to_string(),
            err: String::new(),
        };
        let no_account = |name: &str| {
            refused("no_account", format!("no account `{name}`: `stablehand account list` names those kept"))
        };
        let flag = |name: &str| args.iter().position(|a| *a == name).and_then(|i| args.get(i + 1)).copied();
        match args {
            ["account", "add", name, ..] => {
                let Some(engine) = flag("--engine").filter(|e| engine_vars(e).is_some()) else {
                    return refused("usage", "an engine stablehand knows".into());
                };
                if self.accounts.contains_key(*name) {
                    return refused("name_taken", format!("an account `{name}` is kept already"));
                }
                let sessions =
                    flag("--sessions").and_then(|s| s.parse().ok()).or((engine == "claude-code").then_some(2));
                let (machine, home) = (flag("--machine").map(String::from), flag("--home").map(String::from));
                let account = FakeAccount { engine: engine.into(), machine, home, sessions, ..FakeAccount::default() };
                self.accounts.insert(name.to_string(), account);
                ok(json!({ "account": self.shown(name) }))
            }
            ["account", "show", name] => match self.accounts.contains_key(*name) {
                true => ok(self.show(name)),
                false => no_account(name),
            },
            ["credential", name, "--json"] => {
                let Some(a) = self.accounts.get(*name) else { return no_account(name) };
                let Some((_, token_var, login_file)) = engine_vars(&a.engine) else {
                    return refused("fault", "no engine".into());
                };
                let no_session = |why: String| Said { ok: false, ..refused("no_session", why) };
                if a.off || !a.logged_in_here() {
                    return no_session(format!("account `{name}` is not logged in"));
                }
                match (&a.machine, &a.home, token_var, &a.token) {
                    (Some(m), _, _, _) if *m != stablehand_machine() => {
                        no_session(format!("account `{name}` is bound to {m}"))
                    }
                    (Some(_), Some(home), _, _) => {
                        let path = Path::new(home).join(login_file);
                        if !path.exists() {
                            return no_session(format!("account `{name}` is not logged in: no {}", path.display()));
                        }
                        let files = json!([{ "path": path.display().to_string(), "as": login_file }]);
                        ok(json!({ "name": name, "login": "bound", "files": files }))
                    }
                    (Some(_), None, _, _) => no_session(format!("account `{name}` has no home")),
                    (None, _, Some(var), Some(token)) => {
                        ok(json!({ "name": name, "login": "portable", "env": { var: token } }))
                    }
                    (None, ..) => no_session(format!("account `{name}` is not logged in")),
                }
            }
            ["limit", name, ..] => {
                if !self.accounts.contains_key(*name) {
                    return no_account(name);
                }
                if self.limit_refused {
                    return refused("fault", "stablehand.db: Permission denied (os error 13)".into());
                }
                let resets = match flag("--resets-at") {
                    Some(t) => match factorium_domain::when::parse(t) {
                        Ok(ms) if ms > now => Some(ms),
                        _ => return refused("bad_limit", format!("`{t}` is no RFC 3339 time to come")),
                    },
                    None => None,
                };
                self.limits.insert(name.to_string(), resets);
                let at = factorium_domain::when::utc(now);
                let window = flag("--window");
                self.reported.insert(name.to_string(), (at.clone(), window.map(String::from)));
                ok(
                    json!({ "limit": { "account": name, "at": at, "window": window, "resets_at": resets.map(factorium_domain::when::utc) } }),
                )
            }
            ["read", name] => match self.accounts.contains_key(*name) {
                true => ok(self.read_answer(name, now)),
                false => no_account(name),
            },
            ["command", "show"] => ok(json!({ "commands": self.commands })),
            ["command", "set", ..] if self.set_fault.is_some() => {
                refused("fault", self.set_fault.clone().unwrap_or_default())
            }
            ["command", "set", given @ ..] => {
                let mut commands = self.commands.clone();
                for g in given {
                    let Some((engine, command)) = g.split_once('=') else {
                        return refused("bad_command", format!("{g}: <engine>=<command>"));
                    };
                    if engine_vars(engine).is_none() {
                        return refused("bad_command", format!("{engine}: no such engine"));
                    }
                    // Its program is not checked here: a scenario's stand-in is a path of its own.
                    if command.trim().is_empty() {
                        commands.remove(engine);
                    } else if command.split_whitespace().any(|w| w == "--model") {
                        return refused("bad_command", format!("{engine}: `{command}` names a model"));
                    } else {
                        commands.insert(engine.to_string(), command.to_string());
                    }
                }
                self.commands = commands;
                ok(json!({ "commands": self.commands }))
            }
            ["order", "set", ranks @ ..] => {
                self.order(ranks);
                ok(self.order_shown())
            }
            ["order", "show"] => ok(self.order_shown()),
            ["pick", ..] => {
                let engines: Vec<&str> = args.windows(2).filter(|w| w[0] == "--engine").map(|w| w[1]).collect();
                self.pick(&engines, flag("--model"), flag("--machine"), flag("--running"), now)
            }
            ["status"] | ["status", _] => {
                let only = args.get(1);
                let accounts: Vec<Value> = (self.accounts.iter())
                    .filter(|(n, _)| only.is_none_or(|o| o == n))
                    .map(|(n, a)| {
                        let limit = self.limits.get(n).filter(|l| l.is_none_or(|t| t > now));
                        let limit = limit.map(|l| {
                            let (at, window) = self.reported.get(n).cloned().unwrap_or_default();
                            json!({ "at": at, "resets_at": l.map(factorium_domain::when::utc), "window": window })
                        });
                        let age = a.read_at.map(|at| now - at.min(now));
                        let reading = age.map_or("none", |age| if age > DAY { "old" } else { "fresh" });
                        // Stablehand: used up under a limit, else unknown with no window read,
                        // and the stand-in keeps none.
                        let pace = if limit.is_some() { "used_up" } else { "unknown" };
                        json!({
                            "name": n, "engine": a.engine, "off": a.off, "pace": pace, "limit": limit,
                            "windows": [], "balances": [], "copy_of": null, "failed": a.failed, "reading": reading,
                            "read_age": age.map(|age| format!("{}d {}h", age / DAY, age % DAY / READ_AGAIN)),
                            "read_at": a.read_at.map(|at| factorium_domain::when::utc(at.min(now))),
                            "read_by": null, "read_next": null, "refused": false,
                            "tried_at": a.tried_at.map(factorium_domain::when::utc)
                        })
                    })
                    .collect();
                ok(json!({ "accounts": accounts }))
            }
            _ => refused("usage", format!("no stand-in for {args:?}")),
        }
    }

    /// `account show`'s `account` of `name`.
    fn shown(&self, name: &str) -> Value {
        let a = &self.accounts[name];
        let login = if a.machine.is_some() { "bound" } else { "portable" };
        json!({ "name": name, "engine": a.engine, "login": login, "machine": a.machine, "home": a.home, "sessions": a.sessions, "off": a.off.then_some("off") })
    }

    /// What `account show` answers of `name`.
    fn show(&self, name: &str) -> Value {
        json!({ "account": self.shown(name), "logged_in": self.accounts[name].logged_in_here() })
    }

    /// What `order show` answers.
    fn order_shown(&self) -> Value {
        let order: Vec<Value> = self.order.iter().map(|(e, m)| json!({ "engine": e, "models": m })).collect();
        json!({ "order": order })
    }

    /// The (engine, model) steps a pick walks: the order's, narrowed to
    /// `engines` and `model` where named, those named and not in the order
    /// after the rest; `None`: nothing to walk.
    fn steps(&self, engines: &[&str], model: Option<&str>) -> Option<Vec<(String, Option<String>)>> {
        if engines.is_empty() && self.order.is_empty() {
            return None;
        }
        let mut steps = Vec::new();
        let named = |e: &str| engines.is_empty() || engines.contains(&e);
        for (engine, models) in self.order.iter().filter(|(e, _)| named(e)) {
            match model {
                Some(m) if models.iter().any(|x| x == m) => steps.push((engine.clone(), Some(m.to_string()))),
                Some(_) => {}
                None if models.is_empty() => steps.push((engine.clone(), None)),
                None => steps.extend(models.iter().map(|m| (engine.clone(), Some(m.clone())))),
            }
        }
        let rest: Vec<String> = match engines.is_empty() {
            true => self.order.iter().map(|(e, _)| e.clone()).collect(),
            false => engines.iter().map(|e| e.to_string()).collect(),
        };
        for step in rest.into_iter().map(|e| (e, model.map(String::from))) {
            if !steps.iter().any(|s| *s == step || (model.is_none() && s.0 == step.0)) {
                steps.push(step);
            }
        }
        Some(steps)
    }

    /// `pick [--engine <engine>…] [--model <model>] --machine <machine> --running <running>`.
    fn pick(
        &self,
        engines: &[&str],
        model: Option<&str>,
        machine: Option<&str>,
        running: Option<&str>,
        now: i64,
    ) -> Said {
        let refused = |code: &str, error: String| Said {
            ok: false,
            out: json!({ "error": error, "code": code }).to_string(),
            err: String::new(),
        };
        if let Some(e) = engines.iter().find(|e| engine_vars(e).is_none()) {
            return refused("usage", format!("no engine `{e}`"));
        }
        let Some(steps) = self.steps(engines, model) else {
            return refused("no_order", "nothing to walk: no order is kept and no --engine named".into());
        };
        let machine = machine.map_or_else(stablehand_machine, String::from);
        let mut counts = BTreeMap::new();
        for pair in running.into_iter().flat_map(|r| r.split(',')).filter(|p| !p.is_empty()) {
            let (name, n) = pair.split_once('=').unwrap_or((pair, "0"));
            if !self.accounts.contains_key(name) {
                return refused(
                    "no_account",
                    format!("no account `{name}`: `stablehand account list` names those kept"),
                );
            }
            counts.insert(name, n.parse::<u32>().unwrap_or(0));
        }
        let mut why = Vec::new();
        for (engine, model) in steps {
            let of: Vec<_> = self.accounts.iter().filter(|(_, a)| a.engine == engine).collect();
            if of.is_empty() {
                let said = format!(
                    "no {engine} account is kept: skipped; add one with `stablehand account add <name> --engine {engine}`, \
                     or for its bound logins in homes here, `stablehand account scan --add`"
                );
                why.push(json!({ "engine": engine, "model": model, "account": null, "reason": "no_account", "why": said, "until": null }));
                continue;
            }
            for (name, a) in of {
                let limit = self.limits.get(name).copied().filter(|l| l.is_none_or(|t| t > now));
                let (reason, until) = if a.off {
                    ("off", None)
                } else if a.machine.as_ref().is_some_and(|m| *m != machine) {
                    ("elsewhere", None)
                } else if !a.logged_in_here() {
                    ("not_logged_in", None)
                } else if let Some(until) = limit {
                    ("limit", until)
                } else if a.sessions.is_some_and(|s| counts.get(name.as_str()).copied().unwrap_or(0) >= s) {
                    ("full", None)
                } else {
                    let out = json!({ "engine": engine, "model": model, "account": name, "why": why, "model_in_no_group": [] });
                    return Said { ok: true, out: out.to_string(), err: String::new() };
                };
                let until = until.map(factorium_domain::when::utc);
                let message = match (reason, &a.home) {
                    ("elsewhere", _) => format!("its login is bound to {}, not {machine}", a.machine.as_ref().unwrap()),
                    ("not_logged_in", Some(home)) if engine == "codex" => {
                        format!("not logged in: log it in with `CODEX_HOME={home} codex login` on {machine}")
                    }
                    ("limit", _) => format!(
                        "a session met the account's limit: it lifts at {}",
                        until.as_deref().unwrap_or("its next reading")
                    ),
                    _ => format!("{name}: {reason}"),
                };
                why.push(json!({ "engine": engine, "model": model, "account": name, "reason": reason, "why": message, "until": until }));
            }
        }
        let until = why.iter().filter_map(|u| u["until"].as_str().map(String::from)).min();
        let out = json!({ "none": true, "until": until, "why": why, "model_in_no_group": [] });
        Said { ok: true, out: out.to_string(), err: String::new() }
    }
}

impl StandIn for Mutex<FakeStablehand> {
    fn set_fault(&self, name: &str, on: bool) {
        self.lock().unwrap().fault(name, on);
    }

    fn run(&self, host: &FakeHost, args: &[&str], _: &[(&str, &str)]) -> Said {
        if args.first() == Some(&"pick") {
            let hook = self.lock().unwrap().during.take();
            if let Some(mut run) = hook {
                run();
                self.lock().unwrap().during = Some(run);
            }
        }
        self.lock().unwrap().answer(args, host.clock.now())
    }

    /// A `read` alone runs in a session: held by a scenario, or ended at its limit.
    fn session(&self, args: &[&str], _: Duration, _: &dyn Fn(u32), _: &dyn Fn() -> bool) -> Option<SessionRan> {
        let hook = self.lock().unwrap().during_read.take();
        if let Some(run) = hook {
            run();
        }
        let hung = self.lock().unwrap().hung.as_deref() == args.get(1).copied();
        hung.then(|| SessionRan { timed_out: true, ended: true, ..SessionRan::default() })
    }
}
