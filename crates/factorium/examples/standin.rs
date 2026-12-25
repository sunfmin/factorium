//! The scenario world's stand-ins as one command, so truefit runs each
//! contract case (`truefit.toml`) against the stand-in and the real program
//! the same way. `standin fake` answers from the scenarios' own fakes
//! (`tests/scenarios/fixture/fakes.rs`, the very code, in a world rooted at
//! the case's directory); `standin real` runs the real programs.
//!
//! It reads its steps from stdin, one JSON object a line (`#` lines and
//! blank ones skipped), and prints, a line each, what factorium reads of
//! each answer:
//!
//! - `{"stablehand": "account", "args": ["night"]}` calls the named reader
//!   method and prints its reading. The backend is the fake or the host's
//!   own (`$FACTORIUM_BACKEND`, else `factorium-rex`).
//! - `{"setup": [program, args…]}` seeds accounts, order or inbox. Setup
//!   must succeed. `{"run": […]}` runs only non-faked programs such as git
//!   on both sides, printing success and, with `"stdout": true`, stdout.
//! - `{"wait_ms": n, "only": "real"}`: lets a real terminal settle.
//! - `{"world": {…}}`: sets what a scenario sets of the fake's world
//!   (`slimfit`, `installed`, `tap`, `inbox`, `busy` and `unobserved`);
//!   `real` skips it.
//! - `"only": "fake" | "real"` on any step runs it on that side alone,
//!   unprinted: how each side is brought to the same state.
//! - `"keep": {"name": pointer}` keeps a value of a reading
//!   as `{name}` in later steps, beside `{dir}` (the
//!   working directory), `{uid}`, `{nonce}` (unique to the run), `{machine}` (this one, as
//!   `hostname -s` names it) and
//!   `{scratch}`: the backend cases' one repo per host (truefit.toml).
//! - `{"scratch": branch}`: makes `{scratch}` if need be, keeps its head as
//!   `{sha}`, and removes its worktrees on `branch` and the branch.
//!
//! `TRUEFIT_FAULT`, if set, names a failure the fake answers throughout
//! from the same registry that routes its calls. `real` never reads it.

#[allow(dead_code)]
#[path = "../tests/scenarios/fixture/fakes.rs"]
mod fakes;
#[path = "standin/readers.rs"]
mod readers;

use std::collections::BTreeMap;
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use factorium::host::{
    Backend, Changes, Clock, DEFAULT_BACKEND, ManualClock, Priority, Programs, Reading, Said, SessionRan, System,
    SystemClock, Term, TerminalRun,
};
use fakes::FakeHost;
use serde_json::{Value, json};

fn names() -> impl Iterator<Item = &'static str> {
    fakes::PROGRAMS.iter().flat_map(|p| p.names.iter().copied())
}

/// The programs a side runs: the fake's world, or the machine, where
/// stablehand runs on books of the case's own (`{dir}/.stablehand`), never
/// the host's, and finds the engines a case makes in `{dir}/bin` first.
struct Side(Option<FakeHost>, PathBuf);

impl Side {
    /// The backend as factorium reaches it: the fake's, or the host's own,
    /// `$FACTORIUM_BACKEND` else factorium's default.
    fn backend(&self) -> Backend<'_> {
        let real = std::env::var("FACTORIUM_BACKEND").ok().filter(|_| self.0.is_none());
        Backend::new(self, real.unwrap_or_else(|| DEFAULT_BACKEND.to_string()))
    }
}

impl Programs for Side {
    fn run(&self, program: &str, args: &[&str]) -> Said {
        match &self.0 {
            Some(fake) if names().any(|name| name == program) => fake.run(program, args),
            None if program == "stablehand" => {
                let path = format!("{}:{}", self.1.join("bin").display(), std::env::var("PATH").unwrap_or_default());
                let books = self.1.join(".stablehand");
                System.run_env(program, args, &[("STABLEHAND_CONFIG_DIR", &books.to_string_lossy()), ("PATH", &path)])
            }
            _ => System.run(program, args),
        }
    }

    fn run_session(
        &self,
        program: &str,
        args: &[&str],
        limit: Duration,
        started: &dyn Fn(u32),
        stop: &dyn Fn() -> bool,
    ) -> SessionRan {
        match &self.0 {
            Some(fake) => fake.run_session(program, args, limit, started, stop),
            None if program == "stablehand" => {
                let path =
                    format!("PATH={}:{}", self.1.join("bin").display(), std::env::var("PATH").unwrap_or_default());
                let books = format!("STABLEHAND_CONFIG_DIR={}", self.1.join(".stablehand").display());
                let full: Vec<&str> =
                    [books.as_str(), path.as_str(), program].into_iter().chain(args.iter().copied()).collect();
                System.run_session("env", &full, limit, started, stop)
            }
            None => System.run_session(program, args, limit, started, stop),
        }
    }
}

/// Whether the directory `dir` is made again once a run in it is ended and it is removed: the run
/// starts, in a process group of its own, a program that ignores SIGHUP and writes a file under
/// `dir` every 100 ms (10 s at most).
fn made_again(backend: &Backend, dir: &Path) -> Value {
    let up = dir.join("out/up");
    let command = format!(
        "set -m; (trap '' HUP; for i in $(seq 100); do mkdir -p {0}/out; echo x > {0}/out/up; sleep 0.1; done) & wait",
        dir.display()
    );
    std::fs::create_dir_all(dir).expect("the run's directory");
    let spec = TerminalRun {
        dir,
        title: "truefit",
        group: "factorium:truefit",
        command: &command,
        env: &[],
        limit: Duration::from_secs(30),
        timeout_secs: 30,
        priority: Priority::Normal,
        kept: None,
    };
    let ran = backend.terminal_run(spec, &|_| (), &|| up.exists());
    // A write under way as it goes fails the removal: it is made again then too.
    let removed = std::fs::remove_dir_all(dir);
    std::thread::sleep(Duration::from_millis(500));
    json!({ "ok": ran.ok, "made_again": removed.is_err() || dir.exists() })
}

/// Sets what a scenario sets of the fake's world.
fn set(fake: &FakeHost, to: &Value) {
    let strings = |v: &Value| -> BTreeMap<String, String> {
        let pairs = v.as_object().into_iter().flatten();
        pairs.map(|(k, v)| (k.clone(), v.as_str().map_or_else(|| v.to_string(), str::to_string))).collect()
    };
    fake.programs.slimfit.lock().unwrap().answers.extend(strings(&to["slimfit"]));
    for (name, outcome) in strings(&to["engine_says"]) {
        let outcome = if outcome == "refused" { "refused" } else { "failed" };
        let mut books = fake.programs.stablehand.lock().unwrap();
        books.accounts.get_mut(&name).unwrap().engine_says = Some((outcome, "why, with the fix".into()));
    }
    let mut brew = fake.programs.brew.lock().unwrap();
    // A contract installation comes from its tap. Preserve an explicit tap
    // version, including one supplied by an earlier step before an upgrade.
    brew.tap.extend(strings(&to["tap"]));
    for (formula, version) in strings(&to["installed"]) {
        brew.tap.entry(formula.clone()).or_insert_with(|| version.clone());
        brew.installed.insert(formula, version);
    }
    fake.programs.lightbox.lock().unwrap().inbox.extend(to["inbox"].as_array().into_iter().flatten().cloned());
    if let Some(handle) = to["busy"].as_str() {
        let mut terminals = fake.programs.backend.terminals.lock().unwrap();
        let term = terminals.get_mut(handle).expect("a terminal to be busy");
        (term.busy, term.unobserved) = (true, to["unobserved"] == true);
    }
}

/// A call's result as printed: its value, or that it was refused (each backend words its
/// refusals its own way; factorium only passes them on).
fn made<T: serde::Serialize>(r: Result<T, String>) -> Value {
    r.map_or_else(|_| json!({ "err": "refused" }), |v| json!({ "ok": v }))
}

/// What factorium reads of the backend's answer to `method`.
fn backend(backend: &Backend, method: &str, a: &[String]) -> Value {
    let arg = |i: usize| a.get(i).map(String::as_str).unwrap_or_default();
    let unit = |r: Result<(), String>| made(r.map(|()| true));
    match method {
        "worktree" => {
            made(backend.worktree(arg(0).as_ref(), arg(1), arg(2), arg(3), arg(4)).map(|p| p.display().to_string()))
        }
        "remove" => unit(backend.remove(arg(0).as_ref(), Changes::Keep)),
        "discard" => unit(backend.remove(arg(0).as_ref(), Changes::Discard)),
        "run_ended" => made_again(backend, arg(0).as_ref()),
        "open" => made(backend.open(arg(0).as_ref(), arg(1), arg(2), None)),
        "ready" => unit(backend.ready(arg(0))),
        "send" => unit(backend.send(arg(0), arg(1))),
        "press" => unit(backend.press(arg(0), arg(1))),
        "close" => unit(backend.close(arg(0))),
        "clear" => unit(backend.clear(arg(0).as_ref())),
        "deliver" => made(backend.deliver(arg(0), arg(1), a.get(2).map(String::as_str)).map(|d| format!("{d:?}"))),
        // Which of the three it is: the rows are the harness's, not the backend's.
        "screen" => json!(match backend.screen(arg(0)) {
            Term::Running(_) => "running",
            Term::Exited => "exited",
            Term::Unreadable(_) => "unreadable",
        }),
        // The title the backend lists the terminal under, if it lists it: it lists the
        // host's other terminals too, which no case reads.
        "listed" => made(backend.terminals().map(|t| {
            t.into_iter().find(|(h, _)| h == arg(0)).map(|(_, title)| title).map_or(Value::Null, Value::from)
        })),
        "comment" => unit(backend.comment(arg(0).as_ref(), arg(1))),
        "show_as" => unit(backend.show_as(arg(0).as_ref(), arg(1))),
        // The name and comment the backend lists the worktree at a path with, if it lists it.
        "listed_worktree" => made(backend.worktrees().map(|rows| {
            let row = rows.into_iter().find(|w| w.path == std::path::Path::new(arg(0)));
            row.map_or(Value::Null, |w| json!({ "name": w.name, "comment": w.comment }))
        })),
        // A work dir set aside: the worktree at a path moved to `arg(1)`, then removed by the
        // identity the backend listed it with, and once more, gone; its files deleted after.
        "remove_moved" => {
            let listed =
                backend.worktrees().map(|rows| rows.into_iter().find(|w| w.path == std::path::Path::new(arg(0))));
            let identity = listed.ok().flatten().map(|w| w.identity).unwrap_or_default();
            if let Err(e) = std::fs::rename(arg(0), arg(1)) {
                return json!({ "err": e.to_string() });
            }
            let (removed, again) = (
                unit(backend.remove(std::path::Path::new(&identity), Changes::Discard)),
                unit(backend.remove(std::path::Path::new(&identity), Changes::Discard)),
            );
            let _ = std::fs::remove_dir_all(arg(1));
            json!({ "identity": !identity.is_empty(), "removed": removed, "again": again })
        }
        _ => panic!("no backend call {method}"),
    }
}

/// The scratch repo at `repo`, made if need be, without `branch` or its
/// worktrees (removed through the backend): its head.
fn scratch(side: &Side, repo: &str, branch: &str) -> String {
    side.run("git", &["init", "-q", "-b", "main", repo]);
    let git = |args: &[&str]| side.run("git", &[&["-C", repo], args].concat());
    if !git(&["rev-parse", "HEAD"]).ok {
        git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "base"]);
    }
    let on = format!("branch refs/heads/{branch}");
    let listed = git(&["worktree", "list", "--porcelain"]).out;
    for entry in listed.split("\n\n").filter(|e| e.lines().any(|l| l == on)) {
        if let Some(path) = entry.lines().find_map(|l| l.strip_prefix("worktree ")) {
            let _ = side.backend().remove(path.as_ref(), Changes::Discard);
        }
    }
    git(&["worktree", "prune"]);
    git(&["branch", "-q", "-D", branch]);
    git(&["rev-parse", "HEAD"]).out.trim().to_string()
}

/// `s` with each `{name}` it holds as kept.
fn fill(s: &str, kept: &BTreeMap<String, String>) -> String {
    kept.iter().fold(s.to_string(), |s, (k, v)| s.replace(&format!("{{{k}}}"), v))
}

fn main() {
    let fake = match std::env::args().nth(1).as_deref() {
        Some("fake") => true,
        Some("real") => false,
        _ => panic!("usage: standin fake|real < steps"),
    };
    let dir: PathBuf = std::env::current_dir().unwrap();
    let side = Side(
        fake.then(|| {
            let reading = Reading { cores: 1, memory_free: 100, disk_free: 1, ..Reading::default() };
            // Its clock reads the time a real program reads, so a time past for one is past for both.
            let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_millis() as i64;
            let host = FakeHost::at(&dir, Arc::new(ManualClock::new(now)), reading);
            if let Ok(name) = std::env::var("TRUEFIT_FAULT") {
                host.programs.fault(&name, true);
            }
            host
        }),
        dir.clone(),
    );
    let uid = std::fs::metadata(&dir).map(|m| std::os::unix::fs::MetadataExt::uid(&m)).unwrap();
    let machine = factorium_harness::account::this_machine().unwrap();
    let nonce = format!("{}-{}", std::process::id(), std::time::UNIX_EPOCH.elapsed().unwrap().as_millis());
    let mut kept: BTreeMap<String, String> =
        [("dir", dir.display().to_string()), ("uid", uid.to_string()), ("nonce", nonce), ("machine", machine)]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect();
    let state = if fake {
        dir.clone()
    } else {
        factorium::store(&agent_help::Db::default(), |k| std::env::var_os(k)).unwrap().parent().unwrap().into()
    };
    kept.insert("scratch".into(), state.join("factorium-truefit").display().to_string());
    for line in std::io::stdin().lock().lines() {
        let line = line.unwrap();
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let step: Value = serde_json::from_str(&fill(&line, &kept)).unwrap_or_else(|e| panic!("{e}: {line}"));
        let only = step["only"].as_str();
        if only.is_some_and(|o| o != if fake { "fake" } else { "real" }) {
            continue;
        }
        let strings = |v: &Value| serde_json::from_value::<Vec<String>>(v.clone()).unwrap();
        let printed = if let Some(branch) = step["scratch"].as_str() {
            let sha = scratch(&side, &kept["scratch"], branch);
            kept.insert("sha".into(), sha);
            continue;
        } else if let Some(ms) = step["wait_ms"].as_u64() {
            SystemClock.wait(ms);
            continue;
        } else if let Some(to) = step.get("world") {
            if let Some(fake) = &side.0 {
                set(fake, to);
            }
            continue;
        } else if let Some(setup) = step.get("setup") {
            let setup = strings(setup);
            let args: Vec<_> = setup.iter().map(String::as_str).collect();
            match args.as_slice() {
                ["stablehand", "account", "add", ..]
                | ["stablehand", "order", "set", ..]
                | ["lightbox", "add-text", ..] => {}
                _ => panic!("unknown setup {args:?}"),
            }
            side.run(args[0], &args[1..]).result(args[0], &args[1..]).unwrap();
            continue;
        } else if let Some(run) = step.get("run") {
            let run = strings(run);
            assert!(!names().any(|name| name == run[0]), "use a reader for {}", run[0]);
            let args: Vec<_> = run[1..].iter().map(String::as_str).collect();
            let said = side.run(&run[0], &args);
            let mut answer = json!({ "ok": said.ok });
            if step["stdout"] == true {
                answer["out"] = json!(said.out);
            }
            json!({ "run": run, "said": answer })
        } else {
            let args = step.get("args").map(strings).unwrap_or_default();
            readers::call(&side, &step, &args)
        };
        for (name, pointer) in step["keep"].as_object().into_iter().flatten() {
            let v = printed["made"].pointer(pointer.as_str().unwrap()).and_then(Value::as_str);
            kept.insert(name.clone(), v.unwrap_or_default().to_string());
        }
        if only.is_none() {
            println!("{printed}");
        }
    }
}
