//! rolesmith as the scenarios and truefit's `standin fake` run it, for host's
//! `Rolesmith` (crates/host/src/rolesmith.rs); held to the real one by truefit's
//! rolesmith contract (`truefit.toml`).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;

use factorium::host::Said;
use serde_json::{Value, json};

use super::{During, FakeHost, StandIn};

/// rolesmith as factorium runs it, `doctor --project <dir> --json`,
/// `tool install --project <dir> --json`, `source update --json` and
/// `sync --global --json`, answering as rolesmith does: a
/// directory without `rolesmith.toml` is refused; else each thing its roles
/// lack, an install giving the programs it can.
#[derive(Default)]
pub struct FakeRolesmith {
    /// Before the next doctor or install answers.
    pub during: During,
    /// A doctor that exits before printing JSON, with just this stderr.
    pub doctor_error: Option<String>,
    /// Each project's directory → what its roles lack, as `doctor` lists
    /// each under `error.missing` (`kind`, `name`, `reason`, `fix`).
    pub lacks: BTreeMap<String, Vec<Value>>,
    /// A `sync --global` that refuses with this message, as rolesmith does (exit 1).
    pub global_refused: Option<String>,
    /// Installs refuse while set ([`FakeRolesmith::fault`]).
    install_refused: bool,
}

/// The failures rolesmith can be made to answer (truefit.toml's rolesmith
/// `faults`, named by `TRUEFIT_FAULT` to `standin fake`), each as real
/// rolesmith refuses (`error.kind` `failed`, exit 1): `install-refused`,
/// a `tool install` whose last program's script fails, those before it
/// installed (with none lacking, it refuses at once), as one whose record
/// names a role its library lacks.
pub const ROLESMITH_FAULTS: [&str; 1] = ["install-refused"];

impl FakeRolesmith {
    /// Sets, or clears, the failure `name` (one of [`ROLESMITH_FAULTS`]).
    pub fn fault(&mut self, name: &str, on: bool) {
        match name {
            "install-refused" => self.install_refused = on,
            _ => panic!("no rolesmith fault {name}: {ROLESMITH_FAULTS:?}"),
        }
    }

    /// A program `name` that `dir`'s roles lack, as doctor names it.
    pub fn lacks_program(&mut self, dir: &str, name: &str) {
        let fix = format!("rolesmith tool install --project {dir}");
        let lack = json!({ "kind": "program", "name": name, "reason": format!("check `{name} --version` exits 127"), "fix": fix });
        self.lacks.entry(dir.into()).or_default().push(lack);
    }

    /// An optokens Secret `name` that `dir`'s roles lack, as doctor names it.
    pub fn lacks_entry(&mut self, dir: &str, name: &str) {
        let fix = format!("optokens put {name} --fields TOKEN");
        let lack = json!({ "kind": "entry", "name": name, "reason": "no optokens Secret", "fix": fix });
        self.lacks.entry(dir.into()).or_default().push(lack);
    }

    pub(super) fn answer(&mut self, args: &[&str]) -> Said {
        let refused = |message: String, extra: Option<(&str, Value)>| {
            let mut error = json!({ "kind": "failed", "message": message });
            if let Some((key, list)) = extra {
                error[key] = list;
            }
            Said { ok: false, out: json!({ "error": error }).to_string(), err: format!("rolesmith: {message}\n") }
        };
        match args {
            ["source", "update", "--json"] => return ok_json(json!({ "updated": [] })),
            ["sync", "--global", "--json"] => {
                return match &self.global_refused {
                    Some(message) => refused(message.clone(), None),
                    None => ok_json(json!({ "global": { "adopted": [], "file": "AGENTS.md" }, "tools": [] })),
                };
            }
            _ => {}
        }
        let (verb, dir) = match args {
            ["doctor", "--project", dir, "--json"] => ("doctor", *dir),
            ["tool", "install", "--project", dir, "--json"] => ("install", *dir),
            _ => return refused(format!("no stand-in for {args:?}"), None),
        };
        if verb == "doctor"
            && let Some(err) = &self.doctor_error
        {
            return Said { ok: false, out: String::new(), err: err.clone() };
        }
        if !Path::new(dir).join("rolesmith.toml").is_file() {
            let message = format!(
                "{dir} has no rolesmith.toml: it records no roles; `rolesmith use <role> --into <target> --project {dir}` records one"
            );
            return refused(message, None);
        }
        let lacks = self.lacks.entry(dir.into()).or_default();

        match verb {
            "doctor" if lacks.is_empty() => {
                ok_json(json!({ "entries": [], "host": null, "programs": [], "project": dir, "roles": [] }))
            }
            "doctor" => refused(
                format!("the project lacks {} thing(s), on this machine:", lacks.len()),
                Some(("missing", json!(lacks))),
            ),
            _ => {
                // In order; refused, the last fails, those before it installed.
                let programs = lacks.iter().filter(|l| l["kind"] == "program").map(|l| l["name"].clone());
                let names: Vec<String> = programs.map(|n| n.as_str().unwrap_or_default().to_string()).collect();
                let installed = if self.install_refused { &names[..names.len().saturating_sub(1)] } else { &names[..] };
                lacks.retain(|l| !installed.iter().any(|n| l["name"] == n.as_str()));
                if self.install_refused {
                    let tool = names.last().map_or("install".into(), |n| format!("tool {n}"));
                    return refused(format!("{tool}: its script exits 1: no such toolchain"), None);
                }
                let tools: Vec<Value> =
                    installed.iter().map(|n| json!({ "name": n, "method": "script", "formula": null })).collect();
                ok_json(json!({ "host": null, "project": dir, "roles": [], "tools": tools }))
            }
        }
    }
}

/// A call rolesmith answered, printing `out`.
fn ok_json(out: Value) -> Said {
    Said { ok: true, out: out.to_string(), err: String::new() }
}

impl StandIn for Mutex<FakeRolesmith> {
    fn set_fault(&self, name: &str, on: bool) {
        self.lock().unwrap().fault(name, on);
    }

    fn run(&self, _: &FakeHost, args: &[&str], _: &[(&str, &str)]) -> Said {
        let hook = self.lock().unwrap().during.take();
        if let Some(run) = hook {
            run();
        }
        self.lock().unwrap().answer(args)
    }
}
