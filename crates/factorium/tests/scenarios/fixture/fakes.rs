//! The machine a scenario runs on: its backend, Homebrew, stablehand, slimfit, lark-cli and launchd as
//! programs whose answers the scenario gives, the host's readings and
//! processes, and its one clock. Git is real.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use factorium::host::{Clock, Followed, Git, Host, ManualClock, Printed, Proc, Programs, Reading, Said};
use serde_json::{Value, json};

#[path = "lightbox.rs"]
pub mod lightbox;
use lightbox::FakeLightbox;
#[path = "rolesmith.rs"]
pub mod rolesmith;
use rolesmith::FakeRolesmith;
#[path = "backend.rs"]
pub mod backend;
pub use backend::*;

fn said(ok: bool, out: Value) -> Said {
    Said { ok, out: out.to_string(), err: String::new() }
}
/// The value after `--name` in `args`.
fn flag<'a>(args: &[&'a str], name: &str) -> &'a str {
    args.iter().position(|a| *a == name).and_then(|i| args.get(i + 1)).copied().unwrap_or_default()
}

/// Homebrew as `brew` answers. Its tap holds, once `brew update` sees it,
/// the newest tag of the remote of the formula's name.
#[derive(Default)]
pub struct FakeBrew {
    /// Formula → the version installed.
    pub installed: BTreeMap<String, String>,
    /// Formula → the version the tap has.
    pub tap: BTreeMap<String, String>,
    /// How many more `brew update`s see the tap as it was.
    pub behind: u32,
    /// Install and upgrade succeed and change nothing (Homebrew does not link).
    pub stuck: bool,
    /// How many more installs and upgrades find the formula locked by another brew.
    pub locked: u32,
    /// The other brew installs the tap's version while it holds the lock.
    pub holder_installs: bool,
    /// What installs and upgrades fail with, if they fail as no lock does.
    pub refuses: Option<String>,
    /// Install and upgrade leave PATH's `bin/<name>` on the keg before, and
    /// remove that keg (factorium#244).
    pub stale_link: bool,
    /// `brew link --overwrite` leaves the links as they are.
    pub relink_fails: bool,
    /// Formula → the `bin` dir an install with no keg before copies, as one from the tap's archive.
    pub fresh: BTreeMap<String, PathBuf>,
}

/// The failures the stand-in Homebrew answers when asked (truefit.toml's
/// brew `faults`, named by `TRUEFIT_FAULT` to `standin fake`):
/// `upgrade-refused`, every install and upgrade refused, though `brew
/// update` took effect, as brew refuses one whose download fails.
pub const BREW_FAULTS: [&str; 1] = ["upgrade-refused"];

impl FakeBrew {
    /// Sets, or clears, the failure `name` (one of [`BREW_FAULTS`]).
    pub fn fault(&mut self, name: &str, on: bool) {
        match name {
            "upgrade-refused" => {
                self.refuses = on.then(|| "Error: Failure while executing; `curl` exited with 6".to_string())
            }
            _ => panic!("no Homebrew fault {name}: {BREW_FAULTS:?}"),
        }
    }

    fn answer(&mut self, root: &Path, args: &[&str], keeps_keg: bool) -> Said {
        let text =
            |ok: bool, out: String| Said { ok, out, err: if ok { String::new() } else { "Error: No such keg".into() } };
        let formula = args.last().copied().unwrap_or_default().to_string();
        match args {
            ["update", ..] if self.behind > 0 => {
                self.behind -= 1;
                text(true, String::new())
            }
            ["update", ..] => {
                for remote in std::fs::read_dir(root.join("remotes")).into_iter().flatten().flatten() {
                    let name = remote.file_name().to_string_lossy().trim_end_matches(".git").to_string();
                    let tags = git_of(root, &remote.path(), &["tag", "--sort=-v:refname"]).unwrap_or_default();
                    if let Some(tag) = tags.lines().next() {
                        self.tap.insert(name, tag.trim_start_matches('v').to_string());
                    }
                }
                text(true, String::new())
            }
            ["list", "--formula", _] => text(self.installed.contains_key(&formula), formula.clone()),
            ["list", "--versions", _] => match self.installed.get(&formula) {
                Some(v) => text(true, format!("{formula} {v}\n")),
                None => text(false, String::new()),
            },
            // Fails naming each outdated; one no tap has, it cannot answer; one not installed is not outdated.
            ["outdated", "--quiet", named @ ..] => {
                let known = |f: &&str| self.tap.contains_key(*f) || self.installed.contains_key(*f);
                let newer = |f: &&&str| {
                    self.installed.get(**f).is_some_and(|v| self.tap.get(**f).is_some_and(|tapped| tapped != v))
                };
                let outdated: String = named.iter().filter(newer).map(|f| format!("{f}\n")).collect();
                text(outdated.is_empty() && named.iter().all(known), outdated)
            }
            ["upgrade", _] if !self.installed.contains_key(&formula) => text(false, String::new()),
            ["install" | "upgrade", _] if self.refuses.is_some() => {
                Said { ok: false, out: String::new(), err: self.refuses.clone().unwrap() }
            }
            ["install" | "upgrade", _] if self.locked > 0 => {
                self.locked -= 1;
                if let Some(v) = self.tap.get(&formula).filter(|_| self.holder_installs).cloned() {
                    self.installed.insert(formula.clone(), v.clone());
                    link(root, &formula, &v, Keg::Cleaned, self.fresh.get(&formula));
                }
                let cellar = root.join("brew/Cellar").join(&formula);
                let err = format!(
                    "Error: A `brew upgrade {formula}` process has already locked {}.\nPlease wait for it to finish or terminate it to continue.",
                    cellar.display()
                );
                Said { ok: false, out: String::new(), err }
            }
            // No tap has it, as `brew update` last saw them.
            ["install", _] if !self.tap.contains_key(&formula) && !self.installed.contains_key(&formula) => {
                text(false, String::new())
            }
            ["install" | "upgrade", _] => {
                if let Some(v) = self.tap.get(&formula).filter(|_| !self.stuck) {
                    self.installed.insert(formula.clone(), v.clone());
                    let before = match (self.stale_link, keeps_keg) {
                        (true, _) => Keg::Stale,
                        (false, true) => Keg::Kept,
                        (false, false) => Keg::Cleaned,
                    };
                    link(root, &formula, v, before, self.fresh.get(&formula));
                }
                text(true, format!("==> {} {formula}\n", args[0]))
            }
            // A tapped formula, `tap/name`, is linked by its name alone, as Homebrew links it.
            ["--prefix", _] => {
                let name = formula.rsplit('/').next().unwrap_or_default();
                text(true, format!("{}\n", root.join("brew/opt").join(name).display()))
            }
            ["--prefix"] => text(true, format!("{}\n", root.join("brew").display())),
            ["--cellar", _] => text(true, format!("{}\n", root.join("brew/Cellar").join(&formula).display())),
            ["link", "--overwrite", _] => {
                if !self.relink_fails {
                    link_bin(root, &formula);
                }
                text(true, String::new())
            }
            _ => text(false, String::new()),
        }
    }
}

/// What an install leaves of the keg before.
#[derive(Clone, Copy, PartialEq)]
enum Keg {
    /// Removed, as Homebrew's install cleanup does.
    Cleaned,
    /// Kept, as with `HOMEBREW_NO_INSTALL_CLEANUP`.
    Kept,
    /// Removed, PATH's links left on it.
    Stale,
}

/// Homebrew's layout, where a scenario made one for `formula`: version `v`
/// in the cellar, its binaries copied from the version before (or from `fresh`, with none
/// before), the opt link moved to it, and PATH's links to its binaries; the keg before as
/// `before` says.
fn link(root: &Path, formula: &str, v: &str, before: Keg, fresh: Option<&PathBuf>) {
    let cellar = root.join("brew/Cellar").join(formula);
    let opt = root.join("brew/opt").join(formula);
    let was = opt.canonicalize().ok();
    let Some(bin) = was.as_ref().map(|w| w.join("bin")).or(fresh.cloned()) else { return };
    std::fs::create_dir_all(cellar.join(v)).unwrap();
    Command::new("cp").args(["-R", &bin.to_string_lossy(), &cellar.join(v).to_string_lossy()]).status().unwrap();
    let _ = std::fs::remove_file(&opt);
    std::fs::create_dir_all(opt.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(cellar.join(v), &opt).unwrap();
    if before != Keg::Stale {
        link_bin(root, formula);
    }
    if let Some(was) = was.filter(|w| before != Keg::Kept && *w != cellar.join(v).canonicalize().unwrap()) {
        std::fs::remove_dir_all(was).unwrap();
    }
}

/// Links PATH's `bin/<name>` to each binary of the keg `formula`'s opt link
/// follows, relative as Homebrew links them, over what was there.
pub fn link_bin(root: &Path, formula: &str) {
    let Ok(keg) = root.join("brew/opt").join(formula).canonicalize() else { return };
    let bin = root.join("brew/bin");
    std::fs::create_dir_all(&bin).unwrap();
    let cellar = root.join("brew/Cellar").canonicalize().unwrap();
    let kept = keg.strip_prefix(&cellar).unwrap();
    for program in std::fs::read_dir(keg.join("bin")).into_iter().flatten().flatten() {
        let link = bin.join(program.file_name());
        let _ = std::fs::remove_file(&link);
        let to = Path::new("../Cellar").join(kept).join("bin").join(program.file_name());
        std::os::unix::fs::symlink(to, link).unwrap();
    }
}

/// stablehand as a scenario has it: its register of engine accounts and the
/// limits sessions reported, answering as stablehand does what factorium
/// asks (`pick`, `env`, `limit`, `status`, `account show`), and what a case
/// sets up with (`account add`, `account login`, `order set`). It reads no engine: an
/// account has no windows, so a pick is by name of those that can take one
/// more session.
#[derive(Default)]
pub struct FakeStablehand {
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
}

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
                let out = Command::new("hostname").arg("-s").output().unwrap();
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
                        // Stablehand: used up under a limit, else unknown with no fresh reading,
                        // and the stand-in keeps none.
                        let pace = if limit.is_some() { "used_up" } else { "unknown" };
                        json!({
                            "name": n, "engine": a.engine, "off": a.off, "pace": pace, "limit": limit,
                            "windows": [], "balances": [], "copy_of": null, "failed": null, "reading": "none",
                            "read_age": null, "read_at": null, "read_by": null, "read_next": null,
                            "refused": false, "tried_at": null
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

/// The failures the stand-in slimfit answers when asked (truefit.toml's
/// slimfit `faults`, named by `TRUEFIT_FAULT` to `standin fake`), each as
/// slimfit 0.1.56 answers it: `function-refused`, every `check --mutants
/// --function` listing refused (exit 2), as one of a change whose source
/// its mutation tool cannot parse.
pub const SLIMFIT_FAULTS: [&str; 1] = ["function-refused"];

/// The failures the stand-in launchctl answers when asked (truefit.toml's
/// launchctl `faults`, named by `TRUEFIT_FAULT` to `standin fake`):
/// `bootstrap-refused`, every `bootstrap` refused (`Input/output error`),
/// as real launchd refuses one of a label it already holds.
pub const LAUNCHCTL_FAULTS: [&str; 1] = ["bootstrap-refused"];

/// slimfit's refusal of a `--function` listing (`function-refused`).
/// The Feishu open_id the stand-in lark-cli delivers to: the owner's, as a scenario sets him.
pub const OWNER: &str = "ou_owner";

/// The chat the stand-in lark-cli's cards and the owner's messages are in.
pub const OWNER_CHAT: &str = "oc_owner";

/// The failures the stand-in lark-cli answers when asked (truefit.toml's
/// lark-cli `faults`, named by `TRUEFIT_FAULT` to `standin fake`), each as
/// Feishu refuses (exit 1, its refusal on stderr): `answer-refused`, every
/// tap answered through its token refused, as Feishu refuses a token past
/// its time; `reply-refused`, every reply refused, and `react-refused`,
/// every reaction refused, as Feishu refuses either on a message it does
/// not hold.
pub const LARK_FAULTS: [&str; 3] = ["answer-refused", "reply-refused", "react-refused"];

/// lark-cli as factorium runs it, as its bot (lark-cli 1.0.100): `im
/// +messages-send` delivers a card to the owner alone, the same message for
/// the same idempotency key, and `api PATCH /open-apis/im/v1/messages/<id>`
/// replaces a card it delivered; `api POST /open-apis/interactive/v1/card/update`
/// answers a tap through its token; `im +messages-reply` replies to a message, its text or
/// markdown; `im reactions create` puts a reaction on one;
/// `api GET /open-apis/im/v1/messages/<id>` answers a card's chat and `api GET
/// /open-apis/im/v1/messages` the owner's messages in it from `start_time`; `event
/// consume <key>` runs a listener ([`Listeners`]); anything else is refused as Feishu
/// refuses it, on stderr, exit 1 (lark-cli 1.0.100 prints a refusal there).
#[derive(Default)]
pub struct FakeLark {
    /// Each card delivered, by message_id: what it shows now.
    pub cards: BTreeMap<String, Value>,
    /// The message_id of each idempotency key.
    keys: BTreeMap<String, String>,
    /// Each card delivered or replaced, oldest first: its message_id and the card.
    pub shown: Vec<(String, Value)>,
    /// Each tap answered through its token, oldest first: the token and the card.
    pub answered: Vec<(String, Value)>,
    /// Each reply sent, oldest first: the message replied to and the text, or the markdown.
    pub replies: Vec<(String, String)>,
    /// Each reaction put on a message, oldest first: the message and the emoji_type.
    pub reactions: Vec<(String, String)>,
    /// The owner's messages in his chat, as the listing answers them (`im/v1/messages` items).
    pub messages: Vec<Value>,
    /// The listeners: what each event's consumers print.
    pub listeners: Arc<Mutex<Listeners>>,
    /// The failures of [`LARK_FAULTS`] it answers now.
    faults: std::collections::BTreeSet<String>,
}

/// Each event's listener as the stand-in runs it: started by `event consume`, it says it is
/// ready on stderr (`[event] ready event_key=<key>`) unless told not to, prints each line fed
/// while it runs, and exits when ended. A line fed while none runs is lost, as Feishu loses it.
#[derive(Default)]
pub struct Listeners {
    /// By event: whether one runs, how many started, and the lines fed it not yet printed.
    pub of: BTreeMap<String, Listening>,
    /// The events whose listeners never say they are ready.
    pub unready: Vec<String>,
    /// The message_id of every line fed: messages Feishu holds.
    pub ids: std::collections::BTreeSet<String>,
}

#[derive(Default)]
pub struct Listening {
    pub running: bool,
    pub starts: usize,
    pub fed: Vec<String>,
    /// It exits (code 1) when next looked at ([`Listeners::end`]).
    ending: bool,
}

impl Listeners {
    /// Ends the listener of `key`: from now it hears nothing, and it exits (code 1) when next
    /// looked at.
    pub fn end(&mut self, key: &str) {
        let l = self.of.entry(key.into()).or_default();
        (l.running, l.ending) = (false, true);
    }

    /// Feeds `line` to the listener of `key`: lost if none runs. Whether one ran.
    pub fn feed(&mut self, key: &str, line: &str) -> bool {
        let fed: Value = serde_json::from_str(line).unwrap_or_default();
        self.ids.extend(fed["message_id"].as_str().map(String::from));
        let l = self.of.entry(key.into()).or_default();
        if l.running {
            l.fed.push(line.into());
        }
        l.running
    }
}

/// A listener of the stand-in's, as factorium follows it.
struct FakeFollowed {
    key: String,
    listeners: Arc<Mutex<Listeners>>,
    told_ready: bool,
    exited: bool,
}

impl Followed for FakeFollowed {
    fn take(&mut self) -> Printed {
        let mut all = self.listeners.lock().unwrap();
        let unready = all.unready.contains(&self.key);
        let l = all.of.entry(self.key.clone()).or_default();
        let mut p = Printed { out: std::mem::take(&mut l.fed), err: Vec::new() };
        if !self.told_ready && !unready && !self.exited {
            self.told_ready = true;
            p.err.push(format!("[event] ready event_key={}", self.key));
        }
        p
    }

    fn exited(&mut self) -> Option<Option<i32>> {
        let mut all = self.listeners.lock().unwrap();
        let l = all.of.entry(self.key.clone()).or_default();
        if l.ending {
            (l.ending, l.running, self.exited) = (false, false, true);
        }
        self.exited.then_some(Some(1))
    }
}

impl Drop for FakeFollowed {
    fn drop(&mut self) {
        if !self.exited {
            self.listeners.lock().unwrap().of.entry(self.key.clone()).or_default().running = false;
        }
    }
}

impl FakeLark {
    /// Sets, or clears, the failure `name` (one of [`LARK_FAULTS`]).
    pub fn fault(&mut self, name: &str, on: bool) {
        assert!(LARK_FAULTS.contains(&name), "no lark-cli fault {name}: {LARK_FAULTS:?}");
        if on {
            self.faults.insert(name.into());
        } else {
            self.faults.remove(name);
        }
    }

    fn answer(&mut self, args: &[&str]) -> Said {
        let refused = |code: u64, message: &str| {
            let error =
                json!({ "type": "api", "subtype": "unknown", "code": code, "message": message, "log_id": "<log>" });
            Said {
                ok: false,
                out: String::new(),
                err: json!({ "ok": false, "identity": "bot", "error": error }).to_string(),
            }
        };
        match args {
            ["im", "+messages-send", ..] => {
                if flag(args, "--user-id") != OWNER {
                    return refused(
                        99992351,
                        "Refer to the documentation to fix the error: https://open.feishu.cn/document/uAjLw4CM/ugTN1YjL4UTN24CO1UjN/trouble-shooting/how-to-obtain-openid",
                    );
                }
                let Ok(card) = serde_json::from_str::<Value>(flag(args, "--content")) else {
                    return refused(230001, "invalid message content");
                };
                let next = format!("om_{}", self.cards.len() + 1);
                let id = self.keys.entry(flag(args, "--idempotency-key").to_string()).or_insert(next).clone();
                if !self.cards.contains_key(&id) {
                    self.cards.insert(id.clone(), card.clone());
                    self.shown.push((id.clone(), card));
                }
                let data = json!({ "message_id": id, "chat_id": "oc_owner", "create_time": "0" });
                Said {
                    ok: true,
                    out: json!({ "ok": true, "identity": "bot", "data": data }).to_string(),
                    err: String::new(),
                }
            }
            ["api", "PATCH", path, ..] => {
                let id = path.strip_prefix("/open-apis/im/v1/messages/").unwrap_or_default();
                let content: Value = serde_json::from_str(flag(args, "--data")).unwrap_or_default();
                let card: Option<Value> = content["content"].as_str().and_then(|c| serde_json::from_str(c).ok());
                match (self.cards.get_mut(id), card) {
                    (Some(shown), Some(card)) => {
                        *shown = card.clone();
                        self.shown.push((id.to_string(), card));
                        Said {
                            ok: true,
                            out: json!({ "ok": true, "identity": "bot", "data": {} }).to_string(),
                            err: String::new(),
                        }
                    }
                    _ => refused(99992354, &no_message(id)),
                }
            }
            ["api", "POST", "/open-apis/interactive/v1/card/update", ..] => {
                let data: Value = serde_json::from_str(flag(args, "--data")).unwrap_or_default();
                let token = data["token"].as_str().filter(|t| t.starts_with("c-"));
                match (token.filter(|_| !self.faults.contains("answer-refused")), data.get("card")) {
                    (Some(token), Some(card)) => {
                        self.answered.push((token.into(), card.clone()));
                        ok(json!({}))
                    }
                    _ => refused(300030, "msg: [update token exceed time err], code: 300030"),
                }
            }
            ["im", "+messages-reply", ..] => {
                let id = flag(args, "--message-id");
                if !self.holds(id) || self.faults.contains("reply-refused") {
                    return refused(99992354, &no_message(id));
                }
                let text = if args.contains(&"--markdown") { flag(args, "--markdown") } else { flag(args, "--text") };
                self.replies.push((flag(args, "--message-id").into(), text.into()));
                ok(json!({ "message_id": format!("om_reply_{}", self.replies.len()), "chat_id": OWNER_CHAT }))
            }
            ["im", "reactions", "create", ..] => {
                let id = flag(args, "--message-id");
                if !self.holds(id) || self.faults.contains("react-refused") {
                    return refused(99992354, &no_message(id));
                }
                let data: Value = serde_json::from_str(flag(args, "--data")).unwrap_or_default();
                let emoji = data["reaction_type"]["emoji_type"].as_str().unwrap_or_default();
                self.reactions.push((flag(args, "--message-id").into(), emoji.into()));
                ok(
                    json!({ "reaction_id": format!("r_{}", self.reactions.len()), "reaction_type": { "emoji_type": emoji } }),
                )
            }
            ["api", "GET", "/open-apis/im/v1/messages", ..] => {
                let params: Value = serde_json::from_str(flag(args, "--params")).unwrap_or_default();
                let from: i64 =
                    params["start_time"].as_str().and_then(|t| t.parse::<i64>().ok()).unwrap_or_default() * 1000;
                let at = |m: &Value| m["create_time"].as_str().and_then(|t| t.parse::<i64>().ok()).unwrap_or_default();
                let items: Vec<Value> = self.messages.iter().filter(|m| at(m) >= from).cloned().collect();
                ok(json!({ "has_more": false, "items": items }))
            }
            ["api", "GET", path, ..] => {
                let id = path.strip_prefix("/open-apis/im/v1/messages/").unwrap_or_default();
                match self.cards.contains_key(id) {
                    true => {
                        ok(json!({ "items": [{ "message_id": id, "chat_id": OWNER_CHAT, "msg_type": "interactive" }] }))
                    }
                    false => refused(99992354, &no_message(id)),
                }
            }
            _ => refused(0, "no stand-in for this lark-cli command"),
        }
    }

    /// Whether Feishu holds message `id`: a card delivered, or one of the owner's, fed or listed.
    fn holds(&self, id: &str) -> bool {
        let listed = self.messages.iter().any(|m| m["message_id"] == id);
        self.cards.contains_key(id) || listed || self.listeners.lock().unwrap().ids.contains(id)
    }

    /// `event consume <key> --as bot`: a listener of event `key`.
    fn follow(&self, args: &[&str]) -> Box<dyn Followed> {
        let key = args.get(2).copied().unwrap_or_default().to_string();
        let mut all = self.listeners.lock().unwrap();
        let l = all.of.entry(key.clone()).or_default();
        (l.running, l.starts, l.ending) = (true, l.starts + 1, false);
        Box::new(FakeFollowed { key, listeners: self.listeners.clone(), told_ready: false, exited: false })
    }
}

/// Feishu's refusal of message `id`, which does not exist.
fn no_message(id: &str) -> String {
    format!(
        "The request you send is not a valid {{open_message_id}} or not exists, and the example value is {{om_da5****************dfe}}. Invalid ids: [{id}] . Please see field_violations for details and refer to API documentation to correct accordingly and resubmit"
    )
}

/// lark-cli's answer `data`, as it prints one that went well.
fn ok(data: Value) -> Said {
    Said { ok: true, out: json!({ "ok": true, "identity": "bot", "data": data }).to_string(), err: String::new() }
}

const SLIMFIT_FUNCTION_REFUSED: &str = r#"{"error": [{"fault": "suite rust: its mutation tool listed no mutants of the change; the command's log ends:\nError: failed to parse src/lib.rs", "fix": "fix the command's failure in its log .slimfit/out/rust/mutants-list.log"}]}"#;

/// The machine as a scenario has it.
pub struct FakeHost {
    pub backend: FakeBackend,
    pub brew: Mutex<FakeBrew>,
    pub reading: Mutex<Reading>,
    pub procs: Mutex<Vec<Proc>>,
    /// The host's log, as `log show --style compact` prints the lines its
    /// predicate picks: the memory guard's kills.
    pub log: Mutex<String>,
    /// Whether `log show` is refused the host's log, as for a user not in admin.
    pub log_refused: Mutex<bool>,
    /// Runs each time the processes are read, as every tick does.
    pub reading_procs: Mutex<Option<Box<dyn Fn() + Send>>>,
    /// stablehand: its accounts and the limits reported.
    pub stablehand: Mutex<FakeStablehand>,
    /// Runs before each `stablehand pick` answers: what happens between a start's read and its take.
    pub while_picking: Mutex<Option<Box<dyn FnMut() + Send>>>,
    /// slimfit: its whole command line, else its subcommand → what it prints
    /// (`help picker`, `help reviewer`, `check`).
    pub slimfit: Mutex<BTreeMap<String, String>>,
    /// While set, a `--function` listing is refused (`function-refused`).
    pub slimfit_function_refused: Mutex<bool>,
    /// Runs, once, inside the next `check --mutants` listing, before it answers: a listing that
    /// takes as long as this does.
    pub while_listing: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// Runs, once, inside the next `brew upgrade`, before Homebrew is asked: an upgrade that
    /// takes as long as this does.
    pub while_upgrading: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// Runs, once, inside the next rolesmith command, before it answers: a check that takes as
    /// long as this does.
    pub while_rolesmith: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// rolesmith: what each project's roles lack of this host.
    pub rolesmith: Mutex<FakeRolesmith>,
    /// Programs not found on PATH.
    pub missing: Mutex<Vec<String>>,
    /// The agents launchd has loaded, as `<domain>/<uid>/<label>`.
    pub service: Mutex<Vec<String>>,
    /// How many prints after its bootout still find an agent, as launchd
    /// still holds a running one a moment after bootout returns.
    pub lingers: Mutex<usize>,
    /// Agents booted out that launchd still holds: prints left that find them.
    pub dropping: Mutex<Vec<(String, usize)>>,
    /// While set, launchd refuses every bootstrap (`bootstrap-refused`).
    bootstrap_refused: Mutex<bool>,
    /// Every program run, as `program args…`, oldest first.
    pub ran: Mutex<Vec<String>>,
    /// Runs, once, as the next command is submitted, before it is decided:
    /// what another process records between an app's read and its write.
    pub while_submitting: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// While set, this process reads as gone too: what a later process sees
    /// of one of its runs that died.
    pub gone: Mutex<bool>,
    /// lark-cli: the cards it delivered to the owner on Feishu.
    pub lark: Mutex<FakeLark>,
    /// Runs, once, after the next lark-cli call did what it asks and before its answer reaches
    /// factorium: a call Feishu took and has not answered yet.
    pub while_lark: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// lightbox: what its inbox answers.
    pub lightbox: Mutex<FakeLightbox>,
    /// How far the host's local time is ahead of UTC, seconds.
    pub utc_offset: Mutex<i64>,
    /// The app's one clock: only the scenario moves it.
    pub clock: Arc<ManualClock>,
    pub(super) root: PathBuf,
}

impl FakeHost {
    /// The machine of the world at `root`, its home made, its clock and its
    /// reading as given, nothing else on it yet.
    pub fn at(root: &Path, clock: Arc<ManualClock>, reading: Reading) -> FakeHost {
        make_home(root);
        let (backend, brew, procs, reading_procs) = Default::default();
        let (stablehand, slimfit, missing, service, ran, gone) = Default::default();
        let (while_listing, while_submitting) = Default::default();
        let (lingers, dropping, rolesmith, slimfit_function_refused) = Default::default();
        let (bootstrap_refused, lark, while_upgrading, while_rolesmith) = Default::default();
        let (lightbox, log, log_refused, while_lark, while_picking) = Default::default();
        let reading = Mutex::new(reading);
        FakeHost {
            backend,
            brew,
            reading,
            procs,
            log,
            log_refused,
            reading_procs,
            stablehand,
            while_picking,
            slimfit,
            slimfit_function_refused,
            while_listing,
            while_upgrading,
            while_rolesmith,
            rolesmith,
            missing,
            service,
            lingers,
            dropping,
            bootstrap_refused,
            ran,
            while_submitting,
            gone,
            lark,
            while_lark,
            lightbox,
            utc_offset: Mutex::new(0),
            clock,
            root: root.to_path_buf(),
        }
    }

    /// Sets, or clears, slimfit's failure `name` (one of [`SLIMFIT_FAULTS`]).
    pub fn slimfit_fault(&self, name: &str, on: bool) {
        match name {
            "function-refused" => *self.slimfit_function_refused.lock().unwrap() = on,
            _ => panic!("no slimfit fault {name}: {SLIMFIT_FAULTS:?}"),
        }
    }

    /// Sets, or clears, launchctl's failure `name` (one of [`LAUNCHCTL_FAULTS`]).
    pub fn launchctl_fault(&self, name: &str, on: bool) {
        match name {
            "bootstrap-refused" => *self.bootstrap_refused.lock().unwrap() = on,
            _ => panic!("no launchctl fault {name}: {LAUNCHCTL_FAULTS:?}"),
        }
    }

    /// Whether launchd has factorium's agent loaded in this user's domain.
    pub fn loaded(&self) -> bool {
        let target = self.service_target("user");
        self.service.lock().unwrap().contains(&target)
    }

    /// factorium's agent's name in this user's `domain` (`user`, `gui`).
    pub fn service_target(&self, domain: &str) -> String {
        use std::os::unix::fs::MetadataExt;
        format!("{domain}/{}/com.github.sunfmin.factorium", std::fs::metadata(&self.root).unwrap().uid())
    }

    /// The `brew` commands run, oldest first.
    pub fn brewed(&self) -> Vec<String> {
        self.ran.lock().unwrap().iter().filter_map(|r| r.strip_prefix("brew ")).map(str::to_string).collect()
    }
}

impl Programs for FakeHost {
    /// A screen read that takes past `limit` is waited for until `limit`,
    /// then given up, as the real one is ended.
    fn run_within(&self, program: &str, args: &[&str], limit: std::time::Duration) -> Option<Said> {
        if matches!(program, "factorium-orca" | "factorium-rex")
            && self.backend.read_takes(args).is_some_and(|t| t > limit)
        {
            self.ran.lock().unwrap().push(format!("{program} {}", args.join(" ")));
            std::thread::sleep(limit);
            return None;
        }
        Some(self.run(program, args))
    }

    fn run(&self, program: &str, args: &[&str]) -> Said {
        self.run_env(program, args, &[])
    }

    fn run_env(&self, program: &str, args: &[&str], env: &[(&str, &str)]) -> Said {
        self.ran.lock().unwrap().push(format!("{program} {}", args.join(" ")));
        if !self.found(program) {
            return Said { ok: false, out: String::new(), err: format!("{program}: not found") };
        }
        match program {
            "factorium-orca" | "factorium-rex" => self.backend.answer(&self.root, args, &*self.clock),
            "brew" => {
                let during = (args.first() == Some(&"upgrade")).then(|| self.while_upgrading.lock().unwrap().take());
                if let Some(during) = during.flatten() {
                    during();
                }
                let keeps_keg = env.contains(&("HOMEBREW_NO_INSTALL_CLEANUP", "1"));
                self.brew.lock().unwrap().answer(&self.root, args, keeps_keg)
            }
            "stablehand" => {
                let during = (args.first() == Some(&"pick")).then(|| self.while_picking.lock().unwrap().take());
                if let Some(mut during) = during.flatten() {
                    during();
                    *self.while_picking.lock().unwrap() = Some(during);
                }
                self.stablehand.lock().unwrap().answer(args, self.clock.now())
            }
            "slimfit" => {
                if args.contains(&"--function") && *self.slimfit_function_refused.lock().unwrap() {
                    return Said { ok: false, out: SLIMFIT_FUNCTION_REFUSED.into(), err: String::new() };
                }
                let during = args.contains(&"--mutants").then(|| self.while_listing.lock().unwrap().take());
                if let Some(during) = during.flatten() {
                    during();
                }
                let said = self.slimfit.lock().unwrap();
                // A refusal is printed as slimfit prints one: `{"error": …}`, exit 2.
                let out = said.get(&args.join(" ")).or_else(|| said.get(args[0])).cloned();
                let ok = out.as_ref().is_some_and(|o| !o.starts_with(r#"{"error""#));
                Said { ok, out: out.unwrap_or_default(), err: "slimfit: no such answer".into() }
            }
            "rolesmith" => {
                if let Some(during) = self.while_rolesmith.lock().unwrap().take() {
                    during();
                }
                self.rolesmith.lock().unwrap().answer(args)
            }
            "lark-cli" => {
                let said = self.lark.lock().unwrap().answer(args);
                // Taken first: a call made while it holds is not held behind its lock.
                let during = self.while_lark.lock().unwrap().take();
                during.into_iter().for_each(|d| d());
                said
            }
            "lightbox" => self.lightbox.lock().unwrap().answer(args),
            "log" => super::log::answer(&self.log.lock().unwrap(), *self.log_refused.lock().unwrap(), args),
            "launchctl" => {
                // As launchd: this user's domains, an agent by the label its
                // file names; `user/<uid>` takes only a Background job.
                use std::os::unix::fs::MetadataExt;
                let uid = std::fs::metadata(&self.root).unwrap().uid();
                let mut loaded = self.service.lock().unwrap();
                let mut dropping = self.dropping.lock().unwrap();
                let held = |t: &str, dropping: &[(String, usize)]| dropping.iter().any(|(x, _)| x == t);
                let ok = match args {
                    ["print", t] => {
                        let found = loaded.iter().any(|x| x == t) || held(t, &dropping);
                        if let Some(i) = dropping.iter().position(|(x, _)| x == t) {
                            dropping[i].1 -= 1;
                            if dropping[i].1 == 0 {
                                dropping.remove(i);
                            }
                        }
                        found
                    }
                    ["bootstrap", ..] if *self.bootstrap_refused.lock().unwrap() => false,
                    ["bootstrap", d, file] if *d == format!("user/{uid}") && background(file) => {
                        match label_of(file).map(|l| format!("{d}/{l}")) {
                            Some(t) if !loaded.contains(&t) && !held(&t, &dropping) => {
                                loaded.push(t);
                                true
                            }
                            _ => false,
                        }
                    }
                    ["bootout", t] => match loaded.iter().position(|x| x == t) {
                        Some(i) => {
                            let t = loaded.remove(i);
                            let lingers = *self.lingers.lock().unwrap();
                            if lingers > 0 {
                                dropping.push((t, lingers));
                            }
                            true
                        }
                        None => false,
                    },
                    _ => false,
                };
                Said { ok, out: String::new(), err: if ok { String::new() } else { "Input/output error".into() } }
            }
            _ => Said { ok: false, out: String::new(), err: format!("{program}: not found") },
        }
    }

    fn found(&self, program: &str) -> bool {
        !self.missing.lock().unwrap().iter().any(|m| m == program)
    }

    fn follow(&self, program: &str, args: &[&str]) -> Box<dyn Followed> {
        self.ran.lock().unwrap().push(format!("{program} {}", args.join(" ")));
        assert_eq!((program, args.first().copied()), ("lark-cli", Some("event")), "no stand-in follows {program}");
        self.lark.lock().unwrap().follow(args)
    }

    fn run_session(
        &self,
        program: &str,
        args: &[&str],
        limit: std::time::Duration,
        started: &dyn Fn(u32),
        stop: &dyn Fn() -> bool,
    ) -> factorium::host::SessionRan {
        if matches!(program, "factorium-orca" | "factorium-rex") && args.get(..2) == Some(&["terminal", "run"]) {
            self.ran.lock().unwrap().push(format!("{program} {}", args.join(" ")));
            if !self.found(program) {
                return factorium::host::SessionRan {
                    spawn_err: Some(format!("{program}: not found")),
                    ..Default::default()
                };
            }
            if let Some(why) = self.backend.down.lock().unwrap().clone() {
                return factorium::host::SessionRan {
                    said: said(false, json!({ "error": why })),
                    code: Some(1),
                    ..Default::default()
                };
            }
            let dir = Path::new(flag(args, "--dir"));
            let command = flag(args, "--command");
            let run_limit = if limit == std::time::Duration::MAX {
                std::time::Duration::MAX
            } else if args.contains(&"--timeout") {
                flag(args, "--timeout")
                    .parse::<u64>()
                    .map(std::time::Duration::from_secs)
                    .map_or(limit, |t| t.min(limit))
            } else {
                limit
            };
            let ran =
                factorium::host::run(dir, command, &[], run_limit, factorium::host::Priority::Normal, started, stop);
            let ended = !ran.ok && !ran.timed_out && ran.code == Some(0);
            let answer = json!({
                "exit_code": ran.code,
                "timed_out": ran.timed_out,
                "output": ran.said,
            });
            return factorium::host::SessionRan {
                said: said(true, answer),
                code: Some(0),
                took_ms: ran.took_ms,
                timed_out: ran.timed_out,
                ended,
                spawn_err: None,
            };
        }
        let s = self.run(program, args);
        let code = s.ok.then_some(0).or(Some(1));
        factorium::host::SessionRan { said: s, code, ..Default::default() }
    }
}

/// Whether the agent's file at `file` is a job of the Background session.
fn background(file: &str) -> bool {
    let plist = std::fs::read_to_string(file).unwrap_or_default();
    plist.contains("<key>LimitLoadToSessionType</key>\n\t<string>Background</string>")
}

/// The label a launchd agent's file at `file` names.
fn label_of(file: &str) -> Option<String> {
    let plist = std::fs::read_to_string(file).ok()?;
    let (_, after) = plist.split_once("<key>Label</key>")?;
    let (_, rest) = after.split_once("<string>")?;
    rest.split_once("</string>").map(|(l, _)| l.to_string())
}

impl Host for FakeHost {
    fn programs(&self) -> &dyn Programs {
        self
    }
    fn reading(&self) -> Reading {
        *self.reading.lock().unwrap()
    }
    fn processes(&self) -> Vec<Proc> {
        if let Some(during) = &*self.reading_procs.lock().unwrap() {
            during();
        }
        self.procs.lock().unwrap().clone()
    }
    fn alive(&self, pid: u32) -> bool {
        pid == std::process::id() && !*self.gone.lock().unwrap()
    }
    fn home(&self) -> PathBuf {
        home(&self.root)
    }
    /// Each command submitted asks for it first.
    fn clock(&self) -> Arc<dyn Clock> {
        // Taken first: what it runs submits commands of its own.
        let during = self.while_submitting.lock().unwrap().take();
        during.into_iter().for_each(|d| d());
        self.clock.clone()
    }
    fn utc_offset(&self, _at: i64) -> i64 {
        *self.utc_offset.lock().unwrap()
    }
    fn path(&self) -> Vec<PathBuf> {
        vec![self.root.join("brew/bin")]
    }
}

/// The home of the world at `root`: as a fresh host's, with no identity.
pub(super) fn home(root: &Path) -> PathBuf {
    root.join("home")
}

/// Makes the home of the world at `root`. Its git config turns off git's
/// automatic maintenance, which each fetch, commit and merge would otherwise
/// start as one more process, left running detached (factorium#98), and
/// lets git reach only local paths: a scenario's origin that names a host
/// (`git@example.com:…`) is refused at once, as one that cannot be
/// reached, instead of waiting out ssh's connect timeout (458s of one
/// scenario's wall time, measured 2026-11-26).
pub(super) fn make_home(root: &Path) {
    std::fs::create_dir_all(home(root)).unwrap();
    let config = "[maintenance]\n\tauto = false\n[protocol]\n\tallow = never\n[protocol \"file\"]\n\tallow = always\n";
    std::fs::write(home(root).join(".gitconfig"), config).unwrap();
}

/// git in `dir` as the host of the world at `root` runs it: with its home,
/// which holds no config — a fresh host, with no identity of its own.
pub(super) fn git_of(root: &Path, dir: &Path, args: &[&str]) -> Result<String, String> {
    Git::new(home(root), dir).run(args)
}
