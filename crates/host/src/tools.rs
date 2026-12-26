//! External CLI tools reached through [`Programs`]: slimfit, rolesmith,
//! lightbox, and macOS's `log` for the memory guard. Each tool's command
//! lines and answer parsing live here and nowhere else; scenarios stand in
//! for the programs, held to the real ones by truefit's contracts.

use std::time::Duration;

use factorium_domain::daemon::{Lack, Lacking};
use factorium_domain::memguard::Kill;
use factorium_domain::notice::{Awaited, New, Waiting};
use factorium_domain::{mutants, pick};
use serde_json::Value;

use crate::shell::{Programs, Said};

/// slimfit's goals and mutant listings.
pub struct Slimfit<'a>(pub &'a dyn Programs);

fn slimfit_check<'a>(repo: &'a str, target: Option<&'a str>) -> Vec<&'a str> {
    let on = target.into_iter().flat_map(|t| ["--target", t]);
    ["check", "--repo", repo, "--mutants"].into_iter().chain(on).collect()
}

impl Slimfit<'_> {
    /// The picker's or growth reviewer's goal.
    pub fn help(&self, topic: &str) -> Result<String, String> {
        self.output(&["help", topic])
    }

    /// What a picker judges: slimfit's listing of the change's candidates.
    pub fn listing(&self, repo: &str, target: Option<&str>) -> Result<Option<Value>, String> {
        let args = slimfit_check(repo, target);
        let said = self.0.run("slimfit", &args);
        pick::listing(said.ok, &said.out).map_err(|e| format!("slimfit {}: {e} {}", args.join(" "), said.err.trim()))
    }

    /// The full candidates of functions named in a grouped listing.
    pub fn functions(&self, repo: &str, target: Option<&str>, functions: &[String]) -> Result<Value, String> {
        let mut args = slimfit_check(repo, target);
        args.extend(functions.iter().flat_map(|f| ["--function", f.as_str()]));
        self.json(&args)
    }

    /// Whether the change since its merge base with `target` owes a growth record.
    pub fn growth(&self, repo: &str, target: &str) -> Result<Value, String> {
        self.json(&["check", "--repo", repo, "--growth", "--target", target])
    }

    pub fn promotion(&self, repo: &str, target: &str) -> mutants::ListingAnswer {
        let said = self.0.run("slimfit", &slimfit_check(repo, Some(target)));
        mutants::listed(said.ok, &said.out, &said.err)
    }

    fn json(&self, args: &[&str]) -> Result<Value, String> {
        let out = self.output(args)?;
        serde_json::from_str(&out).map_err(|e| format!("slimfit {}: {e}: {out}", args.join(" ")))
    }

    /// slimfit prints refusals on stdout. Keep both streams on failure.
    fn output(&self, args: &[&str]) -> Result<String, String> {
        let said = self.0.run("slimfit", args);
        if !said.ok {
            return Err(format!("slimfit {}: {} {}", args.join(" "), said.out.trim(), said.err.trim()));
        }
        Ok(said.out)
    }
}

/// rolesmith: what a role directory needs of this host (`sunfmin/rolesmith`).
pub struct Rolesmith<'a>(pub &'a dyn Programs);

impl Rolesmith<'_> {
    /// The file that makes a role directory one rolesmith checks.
    pub const RECORD: &'static str = "rolesmith.toml";
    /// The file at a repo's root that makes it a rolesmith library.
    pub const LIBRARY: &'static str = "library.toml";

    /// What role directory `dir` lacks (`rolesmith doctor`): `None`, nothing.
    pub fn doctor(&self, dir: &str) -> Option<Lacking> {
        let (missing, why) = self.call(&["doctor", "--project", dir, "--json"]).err()?;
        let failed = missing.is_empty().then_some(why);
        Some(Lacking { lacks: missing, failed })
    }

    /// Installs the programs `dir`'s roles lack (`rolesmith tool install`).
    pub fn install(&self, dir: &str) -> Result<(), String> {
        self.call(&["tool", "install", "--project", dir, "--json"]).map_err(|(_, why)| why)
    }

    /// Updates libraries' sources (`rolesmith source update`) and syncs this host's global file.
    pub fn sync_global(&self) -> Result<(), String> {
        for args in [&["source", "update", "--json"][..], &["sync", "--global", "--json"]] {
            let command = args[..args.len() - 1].join(" ");
            self.call(args).map_err(|(_, why)| format!("`rolesmith {command}` failed: {why}"))?;
        }
        Ok(())
    }

    fn call(&self, args: &[&str]) -> Result<(), (Vec<Lack>, String)> {
        let said = self.0.run("rolesmith", args);
        if said.ok { Ok(()) } else { Err(rolesmith_refused(&said)) }
    }
}

fn rolesmith_refused(said: &Said) -> (Vec<Lack>, String) {
    let answer: Value = serde_json::from_str(said.out.trim()).unwrap_or_default();
    let error = &answer["error"];
    let why = error["message"].as_str().unwrap_or(said.err.trim());
    let why = why.strip_prefix("rolesmith: ").unwrap_or(why);
    let why = if why.is_empty() { "it failed and said nothing" } else { why };
    (serde_json::from_value(error["missing"].clone()).unwrap_or_default(), why.into())
}

const LIGHTBOX: &str = "lightbox";
const LIGHTBOX_LIMIT: Duration = Duration::from_secs(10);

/// lightbox: what is new to the owner in his inbox and reviews agents wait on (ADR 0055).
pub struct Lightbox<'a>(pub &'a dyn Programs);

/// Why lightbox gave no answer.
#[derive(serde::Serialize)]
pub enum Unread {
    /// It is not on PATH.
    Missing,
    /// It ran past its limit, was refused, or answered no JSON of its inbox.
    Failed(String),
}

impl Lightbox<'_> {
    /// The projects in the owner's inbox (`lightbox inbox`), or why it gave no answer.
    pub fn inbox(&self) -> Result<Vec<Waiting>, Unread> {
        if !self.0.found(LIGHTBOX) {
            return Err(Unread::Missing);
        }
        self.read_inbox().map_err(Unread::Failed)
    }

    fn read_inbox(&self) -> Result<Vec<Waiting>, String> {
        let said = self
            .0
            .run_within(LIGHTBOX, &["inbox"], LIGHTBOX_LIMIT)
            .ok_or_else(|| format!("`lightbox inbox` did not answer within {}s", LIGHTBOX_LIMIT.as_secs()))?;
        if !said.ok {
            return Err(format!("`lightbox inbox` failed: {}", said.complaint()));
        }
        read_inbox(&said.out)
    }
}

fn read_inbox(out: &str) -> Result<Vec<Waiting>, String> {
    let v: Value = serde_json::from_str(out).map_err(|e| format!("lightbox inbox answered no JSON ({e}): {out}"))?;
    let rows = v["inbox"].as_array().ok_or_else(|| format!("lightbox inbox answered no `inbox` list: {out}"))?;
    let count = |v: &Value| v.as_u64().unwrap_or_default();
    rows.iter()
        .map(|r| {
            let project = r["project"].as_str().ok_or_else(|| format!("a project without its name: {r}"))?;
            let awaited = r["awaited"].as_array().into_iter().flatten().map(|a| Awaited {
                review: count(&a["review"]),
                batch: count(&a["batch"]),
                since: a["since"].as_i64().unwrap_or_default() * 1000,
            });
            let (alignment, texts) = (&r["alignment"], count(&r["pending"]["text"]));
            let new = New { acted: count(&alignment["acted"]), changed: count(&alignment["changed"]), texts };
            Ok(Waiting { project: project.into(), new, awaited: awaited.collect() })
        })
        .collect()
}

const KILL_PREDICATE: &str = r#"process == "logger" AND eventMessage CONTAINS "杀掉""#;

/// The host's memory guard's kills, read from macOS's `log show`.
pub struct Memguard<'a>(pub &'a dyn Programs);

impl Memguard<'_> {
    /// The guard's kills from `from` to `to` (ms since the epoch), local time `offset_min` east of UTC.
    pub fn kills(&self, from: i64, to: i64, offset_min: i32) -> Result<Vec<Kill>, String> {
        if !self.0.found("log") {
            return Ok(Vec::new());
        }
        let (start, end) = (Self::local(from, offset_min), Self::local(to.saturating_add(999), offset_min));
        let args = ["show", "--style", "compact", "--start", &start, "--end", &end, "--predicate", KILL_PREDICATE];
        let said = self.0.run("log", &args);
        if !said.ok {
            let why = said.err.trim();
            return Err(if why.is_empty() { "`log show` failed and said nothing".into() } else { why.into() });
        }
        Ok(said
            .out
            .lines()
            .filter_map(|l| parse_kill(l, offset_min))
            .filter(|k| (from - 999..=to).contains(&k.at))
            .collect())
    }

    /// `at` (ms since the epoch) as `YYYY-MM-DD HH:MM:SS` at `offset_min` east of UTC.
    pub fn local(at: i64, offset_min: i32) -> String {
        let at = at.saturating_add(i64::from(offset_min) * 60_000);
        let t = jiff::Timestamp::from_millisecond(at).unwrap_or(jiff::Timestamp::UNIX_EPOCH);
        t.to_zoned(jiff::tz::TimeZone::UTC).strftime("%Y-%m-%d %H:%M:%S").to_string()
    }
}

fn parse_kill(line: &str, offset_min: i32) -> Option<Kill> {
    let stamp = line.get(..19)?;
    let civil = jiff::civil::DateTime::strptime("%Y-%m-%d %H:%M:%S", stamp).ok()?;
    let at =
        civil.to_zoned(jiff::tz::TimeZone::UTC).ok()?.timestamp().as_millisecond() - i64::from(offset_min) * 60_000;
    let used_mib = line.split_once("总占用 ")?.1.split_once(' ')?.0.parse().ok()?;
    let (pid, rest) = line.split_once("杀掉")?.1.split_once("PID ")?.1.split_once('（')?;
    let (owner, command) = rest.split_once("）：")?;
    let (pid, mib) = (pid.parse().ok()?, owner.rsplit_once('，')?.1.trim_end_matches(" MB").parse().ok()?);
    Some(Kill { at, time: stamp.get(11..)?.to_string(), pid, mib, used_mib, command: command.trim().to_string() })
}

const PMSET: &str = "pmset";
const PMSET_LIMIT: Duration = Duration::from_secs(2);

/// macOS power management (`pmset -g ps`): what power source the host is on.
pub struct Pmset<'a>(pub &'a dyn Programs);

impl Pmset<'_> {
    /// Current power source (e.g. `"battery (95%)"`, `"AC"`, `"UPS"`), or `None`
    /// when `pmset` is unavailable, times out, or prints nothing recognized.
    pub fn power(&self) -> Option<String> {
        if !self.0.found(PMSET) {
            return None;
        }
        let said = self.0.run_within(PMSET, &["-g", "ps"], PMSET_LIMIT)?;
        said.ok.then(|| parse_power(&said.out)).flatten()
    }
}

/// Parses `pmset -g ps` output into a short human-readable power source.
pub fn parse_power(out: &str) -> Option<String> {
    let first = out.lines().next()?;
    let (_, rest) = first.split_once('\'')?;
    let (quoted, _) = rest.split_once('\'')?;
    let charge = out.lines().skip(1).find_map(|l| {
        l.split_whitespace().find(|w| w.trim_end_matches(';').ends_with('%')).map(|w| w.trim_end_matches(';'))
    });
    match quoted.trim() {
        "Battery Power" => Some(match charge {
            Some(pct) => format!("battery ({pct})"),
            None => "battery".into(),
        }),
        "AC Power" => Some("AC".into()),
        "UPS Power" => Some("UPS".into()),
        other if !other.is_empty() => Some(other.to_lowercase()),
        _ => None,
    }
}
