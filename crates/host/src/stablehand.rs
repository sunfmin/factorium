//! stablehand: the engine accounts' one home (sunfmin/stablehand). Every
//! call is `stablehand …`, run through [`Programs`]; its command lines and
//! what its answers mean are read here and nowhere else. The scenarios'
//! stand-in is `fakes.rs`'s stablehand, held to the real one by truefit's
//! stablehand contract (`truefit.toml`). What a session does with an
//! answer is the app's to decide.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;

use crate::shell::{Programs, Said};

/// How long one account's reading may take before it is ended: stablehand waits on each thing it
/// asks for some seconds, the longest an agy home not signed in (60 s).
const READ_LIMIT: Duration = Duration::from_secs(180);

/// stablehand, reached through the programs the host runs.
pub struct Stablehand<'a>(pub &'a dyn Programs);

/// Why a stablehand call failed: its refusal's code, if it refused, and
/// what to say of it, `stablehand <args>: <error> (<code>)` or what it
/// printed when it gave no answer.
#[derive(Debug)]
pub struct Failed {
    pub code: Option<String>,
    pub why: String,
}

/// What one more session may start on, as `stablehand pick` answers it.
#[derive(serde::Serialize)]
pub enum Pick {
    On {
        engine: String,
        model: Option<String>,
        account: String,
    },
    /// None may; until when, if stablehand says, and why each account
    /// walked was passed over.
    None {
        until: Option<String>,
        why: Vec<Passed>,
    },
}

/// An account a pick passed over, if it names one, and why.
#[derive(serde::Serialize)]
pub struct Passed {
    pub account: Option<String>,
    pub why: String,
}

/// An account as `stablehand account show` answers it.
#[derive(serde::Serialize)]
pub struct Account {
    /// Its engine: a harness's key, as stablehand names it.
    pub engine: String,
    /// The machine its login is bound to, if it is bound.
    pub machine: Option<String>,
    /// Why it is off, as stablehand's JSON says it, if it is off.
    pub off: Option<String>,
    pub logged_in: bool,
}

/// What a session on an account is handed of its login.
#[derive(serde::Serialize)]
pub struct Credential {
    /// A portable login's variables (its token), for the secrets file.
    pub env: Vec<(String, String)>,
    /// A bound login's files: where the session's home holds each, and the
    /// file in the account's home it links to.
    pub files: Vec<(String, PathBuf)>,
}

/// An account as its books say now (`stablehand status`), as far as its reading goes.
#[derive(serde::Serialize)]
pub struct Book {
    pub name: String,
    pub engine: String,
    pub off: bool,
    /// Whether its newest reading can be judged by: stablehand's own `reading`, `old` past a day,
    /// `none` for one never read.
    pub fresh: bool,
    /// How long ago that was, if it was ever read.
    pub age: Option<String>,
    /// Why its last try failed, with the fix, if it did.
    pub failed: Option<String>,
}

/// What came of having an account read.
#[derive(serde::Serialize)]
pub struct Read {
    pub account: String,
    /// `read`, `failed`, `refused` or `waits`, as stablehand says it.
    pub outcome: String,
    /// Why it failed or was refused, with the fix.
    pub error: Option<String>,
}

fn text(v: &Value, k: &str) -> Option<String> {
    v[k].as_str().map(str::to_string)
}

impl Stablehand<'_> {
    /// What `stablehand <args>` answered, one JSON object; its refusal, or
    /// why it could not be run or read.
    fn call(&self, args: &[&str]) -> Result<Value, Failed> {
        Self::answer(args, self.0.run("stablehand", args))
    }

    /// What it `said` to `args`, as [`Self::call`] answers it.
    fn answer(args: &[&str], said: Said) -> Result<Value, Failed> {
        let line = format!("stablehand {}", args.join(" "));
        let out: Option<Value> = serde_json::from_str(&said.out).ok();
        match out {
            Some(v) if said.ok && v.get("error").is_none() => Ok(v),
            Some(v) if v.get("error").is_some() => {
                let (error, code) = (v["error"].as_str().unwrap_or_default(), v["code"].as_str().unwrap_or_default());
                Err(Failed { code: Some(code.to_string()), why: format!("{line}: {error} ({code})") })
            }
            _ => Err(Failed { code: None, why: format!("{line}: {}", said.err.trim()) }),
        }
    }

    /// `stablehand pick` on `machine`, `running` sessions running on each
    /// account, its walk narrowed to `engines` (all, if none) and `model`.
    pub fn pick(
        &self,
        machine: &str,
        engines: &[String],
        model: Option<&str>,
        running: &BTreeMap<String, u32>,
    ) -> Result<Pick, Failed> {
        let mut args = vec!["pick", "--machine", machine];
        for engine in engines {
            args.extend(["--engine", engine]);
        }
        if let Some(model) = model {
            args.extend(["--model", model]);
        }
        let counts: Vec<String> = running.iter().map(|(a, n)| format!("{a}={n}")).collect();
        let counts = counts.join(",");
        if !counts.is_empty() {
            args.extend(["--running", &counts]);
        }
        let answer = self.call(&args)?;
        if let (Some(engine), Some(account)) = (text(&answer, "engine"), text(&answer, "account")) {
            return Ok(Pick::On { engine, model: text(&answer, "model"), account });
        }
        let why = answer["why"].as_array().into_iter().flatten();
        let why = why.map(|u| Passed { account: text(u, "account"), why: text(u, "why").unwrap_or_default() });
        Ok(Pick::None { until: text(&answer, "until"), why: why.collect() })
    }

    /// The engines' commands it keeps (`stablehand command show`), only
    /// those with one kept.
    pub fn commands(&self) -> Result<BTreeMap<String, String>, Failed> {
        let shown = self.call(&["command", "show"])?;
        serde_json::from_value(shown["commands"].clone())
            .map_err(|e| Failed { code: None, why: format!("stablehand command show: {e}") })
    }

    /// Keeps `command` as `engine`'s (`stablehand command set`).
    pub fn set_command(&self, engine: &str, command: &str) -> Result<(), Failed> {
        self.call(&["command", "set", &format!("{engine}={command}")]).map(|_| ())
    }

    /// The account `name` (`stablehand account show`).
    pub fn account(&self, name: &str) -> Result<Account, Failed> {
        let shown = self.call(&["account", "show", name])?;
        let a = &shown["account"];
        Ok(Account {
            engine: a["engine"].as_str().unwrap_or_default().to_string(),
            machine: text(a, "machine"),
            off: (!a["off"].is_null()).then(|| a["off"].to_string()),
            logged_in: shown["logged_in"] == true,
        })
    }

    /// What a session on `account` is handed of its login (`stablehand
    /// credential --json`).
    pub fn credential(&self, account: &str) -> Result<Credential, Failed> {
        let answer = self.call(&["credential", account, "--json"])?;
        let env = answer["env"].as_object().into_iter().flatten();
        let env = env.filter_map(|(name, v)| Some((name.clone(), v.as_str()?.to_string())));
        let files = answer["files"].as_array().into_iter().flatten();
        let files = files.filter_map(|f| Some((f["as"].as_str()?.to_string(), PathBuf::from(f["path"].as_str()?))));
        Ok(Credential { env: env.collect(), files: files.collect() })
    }

    /// Tells it a session on `account` met its limit (`stablehand limit`):
    /// until `resets_at` (RFC 3339), else until it next reads the account,
    /// in its `window` (`None`: the whole account).
    pub fn limit(&self, account: &str, resets_at: Option<&str>, window: Option<&str>) -> Result<(), Failed> {
        let mut args = vec!["limit", account];
        if let Some(at) = resets_at {
            args.extend(["--resets-at", at]);
        }
        if let Some(window) = window {
            args.extend(["--window", window]);
        }
        self.call(&args).map(|_| ())
    }

    /// The accounts as its books say now (`stablehand status`).
    pub fn status(&self) -> Result<Value, Failed> {
        Ok(self.call(&["status"])?["accounts"].take())
    }

    /// The books of each account a start can pick: not off, and of an engine in the order it
    /// walks (`stablehand order show`) or in `pinned`.
    pub fn pickable(&self, pinned: &[String]) -> Result<Vec<Book>, Failed> {
        let order = self.call(&["order", "show"])?["order"].take();
        let walked = |e: &str| order.as_array().into_iter().flatten().any(|s| s["engine"] == e);
        let status = self.status()?;
        let books = status.as_array().into_iter().flatten().map(|a| Book {
            name: text(a, "name").unwrap_or_default(),
            engine: text(a, "engine").unwrap_or_default(),
            off: a["off"] == true,
            fresh: a["reading"] == "fresh",
            age: text(a, "read_age"),
            failed: text(a, "failed"),
        });
        Ok(books.filter(|b| !b.off && (walked(&b.engine) || pinned.contains(&b.engine))).collect())
    }

    /// Has it read `account` from its engine (`stablehand read`), at most once an hour, as it
    /// holds itself; ended, with all it started, past [`READ_LIMIT`].
    pub fn read(&self, account: &str) -> Result<Read, Failed> {
        let args = ["read", account];
        let ran = self.0.run_session("stablehand", &args, READ_LIMIT, &|_| (), &|| false);
        if ran.timed_out {
            let why = format!("stablehand read {account}: no answer in {} s, ended", READ_LIMIT.as_secs());
            return Err(Failed { code: None, why });
        }
        let err = ran.spawn_err.unwrap_or(ran.said.err);
        let answer = Self::answer(&args, Said { err, ..ran.said })?;
        let read = &answer["reads"][0];
        Ok(Read {
            account: account.to_string(),
            outcome: text(read, "outcome").unwrap_or_default(),
            error: text(read, "error"),
        })
    }
}
