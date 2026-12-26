//! The built binary: arguments parse, answers are JSON, refusals exit 1,
//! the database is where the environment says, and the guard keeps each
//! session to its own commands.

use factorium_host::fork::Alone as _;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

use crate::fixture::{Dir, bin, run, run_with, sh};

/// With no `--db`, the database is the file `FACTORIUM_DB` names, else it
/// lives under `XDG_DATA_HOME`, else under `HOME`'s `.local/share` (a Mac's
/// usual case); an empty one counts as unset, and with none of them there is
/// no store, never one in the working directory.
#[test]
fn the_default_database_is_under_xdg_data_home_else_under_home_s_local_share() {
    let env = |vars: &'static [(&'static str, &'static str)]| {
        move |name: &str| vars.iter().find(|(k, _)| *k == name).map(|(_, v)| (*v).into())
    };
    let none = agent_help::Db::default();
    let store = |vars| factorium::store(&none, env(vars)).map_err(|r| r.code);
    assert_eq!(store(&[("FACTORIUM_DB", "/x/f.db"), ("XDG_DATA_HOME", "/x/data")]), Ok("/x/f.db".into()));
    let both = &[("FACTORIUM_DB", ""), ("XDG_DATA_HOME", "/x/data"), ("HOME", "/x/home")];
    assert_eq!(store(both), Ok("/x/data/factorium/factorium.db".into()));
    let home = &[("XDG_DATA_HOME", ""), ("HOME", "/x/home")];
    assert_eq!(store(home), Ok("/x/home/.local/share/factorium/factorium.db".into()));
    assert_eq!(store(&[]), Err("no_store_path".to_string()));
    let given = agent_help::Db { db: Some("/x/given.db".into()) };
    assert_eq!(factorium::store(&given, env(&[("FACTORIUM_DB", "/x/f.db")])).ok(), Some("/x/given.db".into()));
}

#[test]
fn the_owner_alone_marks_an_issue_urgent_by_an_edit_and_files_one_ahead() {
    let dir = Dir::new();
    sh(
        &dir.0,
        "git init -q -b main seed && cd seed && git commit -q --allow-empty -m start && cd .. && git clone -q seed web",
    );
    assert!(run(&dir, &["checkout", "add", "web", dir.0.join("web").to_str().unwrap()]).0);
    assert_eq!(run(&dir, &["issue", "add", "web", "Fix it now", "--body-file", "body"]).1["urgent"], json!(false));
    let (ok, marked) = run(&dir, &["issue", "edit", "web", "1", "--urgent"]);
    assert_eq!((ok, marked["urgent"].clone()), (true, json!(true)), "{marked}");
    assert_eq!(run(&dir, &["issue", "add", "web", "Later", "--body-file", "body"]).1["urgent"], json!(false));
    assert_eq!(run(&dir, &["issue", "edit", "web", "1", "--no-urgent"]).1["urgent"], json!(false));
    assert_eq!(run(&dir, &["issue", "edit", "web", "2", "--urgent"]).1["urgent"], json!(true));
    let (_, list) = run(&dir, &["issue", "list", "web"]);
    assert_eq!((list[0]["urgent"].clone(), list[1]["urgent"].clone()), (json!(false), json!(true)), "{list}");
    let (ok, filed) = run(&dir, &["issue", "add", "web", "QA trial", "--body-file", "body", "--ahead"]);
    assert_eq!((ok, filed["ahead"].clone()), (true, json!(true)), "{filed}");
    assert_eq!(run(&dir, &["issue", "show", "web", "3", "--brief"]).1["ahead"], json!(true));
    // Both are the owner's: `worker file` has neither.
    for mark in ["--ahead", "--urgent"] {
        let worker = bin(&dir)
            .args(["worker", "file", "web", "Now", "--body-file", "-", mark])
            .env("FACTORIUM_WORKER", "1")
            .output_alone()
            .unwrap();
        let said = String::from_utf8_lossy(&worker.stderr);
        assert_eq!(worker.status.code(), Some(2), "{said}");
        assert!(said.contains(&format!("unexpected argument '{mark}'")), "{said}");
    }
}

/// A comment's author is who wrote it: `issue comment` from the watch's
/// session is the watch's, from the owner's the owner's. So is a record made in one, which the
/// owner overrules, as one an issue's body holds.
#[test]
fn a_comment_and_a_record_are_by_whoever_s_session_writes_them_and_the_owner_overrules_one() {
    let dir = Dir::new();
    sh(
        &dir.0,
        "git init -q -b main seed && cd seed && git commit -q --allow-empty -m start && cd .. && git clone -q seed web",
    );
    assert!(run(&dir, &["checkout", "add", "web", dir.0.join("web").to_str().unwrap()]).0);
    std::fs::write(dir.0.join("decided"), "Decided (s, for Felix): keep v1\nUndo: use v2").unwrap();
    assert!(run(&dir, &["issue", "add", "web", "API", "--body-file", "decided"]).0);
    let record = "Decided (watch, for Felix): parked it\nUndo: unpark";
    assert!(run_with(&dir, &[("FACTORIUM_WATCH", "1")], &["issue", "comment", "web", "1", record]).0);
    let (ok, shown) = run(&dir, &["issue", "comment", "web", "1", "go on"]);
    assert!(ok, "{shown}");
    let by: Vec<_> = shown["comments"].as_array().unwrap().iter().map(|c| c["by"].clone()).collect();
    assert_eq!(by, [json!("watch"), json!("owner")], "{shown}");
    assert_eq!(run(&dir, &["decided", "D2"]).1["who"], json!("watch"));
    let (ok, said) = run(&dir, &["decided", "D1", "--overrule", "use v2"]);
    assert_eq!((ok, said["commented"].clone()), (true, json!("web#1")), "{said}");
    assert_eq!(run(&dir, &["decided", "D1"]).1["overruled"][0]["text"], json!("use v2"));
}

/// The owner's comment keeps the agent conversation its command ran in, as each engine
/// names it to its tools; one from a shell of none, and the watch's, null.
#[test]
fn the_owner_s_comment_names_the_agent_conversation_it_was_written_in() {
    let dir = Dir::new();
    sh(
        &dir.0,
        "git init -q -b main seed && cd seed && git commit -q --allow-empty -m start && cd .. && git clone -q seed web",
    );
    assert!(run(&dir, &["checkout", "add", "web", dir.0.join("web").to_str().unwrap()]).0);
    assert!(run(&dir, &["issue", "add", "web", "API", "--body-file", "body"]).0);
    let last = |env: &[(&str, &str)], args: &[&str]| {
        let (ok, shown) = run_with(&dir, env, args);
        assert!(ok, "{shown}");
        let c = shown["comments"].as_array().unwrap().last().unwrap().clone();
        (c["by"].clone(), c.get("conversation").cloned())
    };
    let comment = |env: &[(&str, &str)]| last(env, &["issue", "comment", "web", "1", "go on"]);
    let named = |engine: &str, id: &str| (json!("owner"), Some(json!({ "engine": engine, "id": id })));
    let (codex, claude) = (("CODEX_THREAD_ID", "t1"), ("CLAUDE_CODE_SESSION_ID", "s1"));
    assert_eq!(comment(&[claude]), named("claude-code", "s1"));
    assert_eq!(comment(&[("ANTIGRAVITY_CONVERSATION_ID", "a1")]), named("agy", "a1"));
    assert_eq!(comment(&[claude, codex]), named("codex", "t1"), "both: codex, started from claude-code");
    assert_eq!(comment(&[codex]), named("codex", "t1"));
    let (_, log) = run(&dir, &["changes", "--kind", "issue"]);
    let event = log["changes"].as_array().unwrap().last().unwrap();
    assert_eq!(event["data"]["conversation"], json!({ "engine": "codex", "id": "t1" }), "{event}");
    assert_eq!(comment(&[]), (json!("owner"), Some(json!(null))));
    assert_eq!(comment(&[("CODEX_THREAD_ID", "")]), (json!("owner"), Some(json!(null))), "empty names none");
    assert_eq!(comment(&[claude, ("FACTORIUM_WATCH", "1")]), (json!("watch"), Some(json!(null))));

    // So do the notes `issue add` and `issue block` keep.
    let apart = ["--why", "its route", "--apart", "sooner: the owner uses the first by itself"];
    let add = ["issue", "add", "web", "UI", "--body-file", "body", "--blocked-by", "1"];
    assert_eq!(last(&[claude], &[&add[..], &apart].concat()), named("claude-code", "s1"));
    assert!(run(&dir, &["issue", "add", "web", "CLI", "--body-file", "body"]).0);
    let block = ["issue", "block", "web", "3", "--by", "1"];
    assert_eq!(last(&[codex], &[&block[..], &apart].concat()), named("codex", "t1"));
}

#[test]
fn the_cli_records_in_the_xdg_database_and_answers_json() {
    let dir = Dir::new();
    sh(
        &dir.0,
        "git init -q -b main seed && cd seed && git commit -q --allow-empty -m start && cd .. \
         && git clone -q --bare seed remote.git && git clone -q remote.git web",
    );
    let repo = dir.0.join("web");

    let (ok, added) = run(&dir, &["checkout", "add", "web", repo.to_str().unwrap()]);
    assert!(ok, "{added}");
    assert!(dir.0.join("data/factorium/factorium.db").exists());

    let (ok, issue) = run(&dir, &["issue", "add", "web", "Fix it", "--body-file", "body"]);
    assert!(ok);
    assert_eq!(issue["number"], json!(1));
    assert!(issue["body"].as_str().unwrap().ends_with(".\n\nbody"), "{issue}");
    let (ok, brief) = run(&dir, &["issue", "show", "web", "1", "--brief"]);
    assert_eq!((ok, brief.get("body"), brief["title"].clone()), (true, None, json!("Fix it")), "{brief}");
    let (ok, list) = run(&dir, &["issue", "list", "web"]);
    assert!(ok);
    assert_eq!((list[0]["title"].clone(), list[0]["urgent"].clone()), (json!("Fix it"), json!(false)));
    let (_, checkouts) = run(&dir, &["checkout", "list"]);
    assert_eq!(checkouts[0]["proving"], "proving");
    // Every checkout's landings, the last day.
    let (ok, spent) = run(&dir, &["spent", "--since", "24h"]);
    assert_eq!((ok, spent["checkouts"][0]["checkout"].clone()), (true, json!("web")), "{spent}");
    assert_eq!(spent["checkouts"][0]["issues_landed"], 0, "{spent}");
    assert!(spent["since"].as_i64().is_some(), "a span is read back from now: {spent}");
    let (ok, shown) = run(&dir, &["checkout", "show", "web"]);
    assert_eq!((ok, shown["name"].clone(), shown["fits"].clone()), (true, json!("web"), json!([])), "{shown}");
    // A default role named, then taken away, through the CLI.
    let dirs = dir.0.to_str().unwrap();
    assert_eq!(run(&dir, &["checkout", "edit", "web", "--role", dirs]).1["role"], json!(dirs));
    assert_eq!(run(&dir, &["checkout", "edit", "web", "--no-role"]).1["role"], json!(null));
    // Its idle work turned off on this host, then on again with the role named and taken away.
    let off = run(&dir, &["checkout", "edit", "web", "--no-idle", "--role", dirs]).1;
    assert_eq!((off["idle_off"].clone(), off["role"].clone()), (json!(true), json!(dirs)), "{off}");
    assert_eq!(run(&dir, &["checkout", "list"]).1[0]["idle_off"], json!(true));
    let on = run(&dir, &["checkout", "edit", "web", "--idle", "--no-role"]).1;
    assert_eq!((on["idle_off"].clone(), on["role"].clone()), (json!(false), json!(null)), "{on}");
    let bare = bin(&dir).args(["checkout", "edit", "web"]).output_alone().unwrap();
    assert!(!bare.status.success(), "an edit names what it changes");
    let (ok, settings) = run(&dir, &["settings", "silent_bound"]);
    assert!(ok);
    assert_eq!(settings["value"], 1800);
    assert_eq!(settings["unit"], "seconds");

    // An issue's life by the owner's hand, each step answering the issue.
    let issue = |args: &[&str]| {
        let (ok, answer) = run(&dir, &[&["issue"], args].concat());
        assert!(ok, "{args:?}: {answer}");
        answer
    };
    issue(&["add", "web", "Then this", "--body-file", "body", "--waiting-for-human"]);
    // One change is one issue: a wait for web#1, not started, says why they are apart.
    const APART: [&str; 2] = ["--apart", "sooner: the owner uses the first by itself"];
    for same in [
        &["issue", "block", "web", "2", "--by", "1", "--why", "its schema"][..],
        &["issue", "add", "web", "x", "--body-file", "body", "--blocked-by", "1", "--why", "its schema"],
    ] {
        let (ok, answer) = run(&dir, same);
        assert_eq!((ok, answer["error"]["code"].clone()), (false, json!("not_apart")), "{same:?}: {answer}");
    }
    // Every block says why (factorium#285): without one it is refused, at block and at add.
    for bare in [
        &["issue", "block", "web", "2", "--by", "1", APART[0], APART[1]][..],
        &["issue", "add", "web", "x", "--body-file", "body", "--blocked-by", "1", APART[0], APART[1]],
    ] {
        let (ok, answer) = run(&dir, bare);
        assert_eq!((ok, answer["error"]["code"].clone()), (false, json!("no_why")), "{bare:?}: {answer}");
    }
    // Each `--why` is its `--blocked-by`'s, the one before it; one left without is named.
    let two = [
        "add",
        "web",
        "x",
        "--body-file",
        "body",
        APART[0],
        APART[1],
        "--blocked-by",
        "1",
        "--why",
        "its schema",
        "--blocked-by",
        "2",
        "--why",
        "its API",
    ];
    let both = issue(&two);
    let whys: Vec<_> = both["waits"].as_array().unwrap().iter().map(|w| w["why"].clone()).collect();
    assert_eq!(whys, [json!("its schema"), json!("its API")], "{both}");
    let (ok, answer) = run(
        &dir,
        &[
            "issue",
            "add",
            "web",
            "x",
            "--body-file",
            "body",
            APART[0],
            APART[1],
            "--blocked-by",
            "1",
            "--why",
            "a",
            "--blocked-by",
            "2",
        ],
    );
    assert_eq!((ok, answer["error"]["code"].clone()), (false, json!("no_why")), "{answer}");
    assert!(answer["error"]["message"].as_str().unwrap().contains("#2"), "{answer}");
    let (ok, answer) = run(
        &dir,
        &[
            "issue",
            "add",
            "web",
            "x",
            "--body-file",
            "body",
            APART[0],
            APART[1],
            "--blocked-by",
            "1",
            "--why",
            "a",
            "--why",
            "b",
        ],
    );
    assert_eq!((ok, answer["error"]["code"].clone()), (false, json!("why_twice")), "{answer}");
    // A `--why` before every `--blocked-by` is the person's: refused without `--waiting-for-human`.
    let lead = [
        "issue",
        "add",
        "web",
        "x",
        "--body-file",
        "body",
        APART[0],
        APART[1],
        "--why",
        "a",
        "--blocked-by",
        "1",
        "--why",
        "b",
        "--blocked-by",
        "2",
    ];
    let (ok, answer) = run(&dir, &lead);
    assert_eq!((ok, answer["error"]["code"].clone()), (false, json!("why_unbound")), "{answer}");
    // One `--why` with one `--blocked-by`, before or after it, is the block's, and the person's too.
    let one = issue(&[
        "add",
        "web",
        "x",
        "--body-file",
        "body",
        APART[0],
        APART[1],
        "--why",
        "its schema",
        "--blocked-by",
        "1",
        "--waiting-for-human",
    ]);
    assert_eq!(
        (one["waits"][0]["why"].clone(), one["reason"].clone()),
        (json!("its schema"), json!("its schema")),
        "{one}"
    );
    let mixed = [
        "add",
        "web",
        "x",
        "--body-file",
        "body",
        APART[0],
        APART[1],
        "--waiting-for-human",
        "--why",
        "ask",
        "--blocked-by",
        "1",
        "--why",
        "schema",
    ];
    let mixed = issue(&mixed);
    assert_eq!((mixed["waits"][0]["why"].clone(), mixed["reason"].clone()), (json!("schema"), json!("ask")), "{mixed}");
    let alone = bin(&dir)
        .args(["issue", "add", "web", "x", "--body-file", "body", "--why", "nothing to wait for"])
        .output_alone()
        .unwrap();
    assert!(!alone.status.success(), "a why names a wait");
    let blocked = issue(&["block", "web", "2", "--by", "1", "--why", "needs its schema", APART[0], APART[1]]);
    assert_eq!(blocked["blocked_by"], json!([1]));
    assert_eq!(blocked["waits"][0]["why"], "needs its schema", "{blocked}");
    // A time it waits for: set with its offset, shown in UTC, undone with no time named.
    let until = issue(&["block", "web", "2", "--until", "2026-11-23T14:34:37+09:00"]);
    assert_eq!(until["not_before"]["utc"], "2026-11-23T05:34:37Z", "{until}");
    assert_eq!(issue(&["block", "web", "2", "--until", "--undo"])["not_before"], json!(null));
    let timed = issue(&[
        "add",
        "web",
        "Recount",
        "--body-file",
        "body",
        "--not-before",
        "2026-11-23T05:34:37Z",
        "--waiting-for-human",
    ]);
    assert_eq!(timed["not_before"]["ms"], until["not_before"]["ms"], "{timed}");
    let (ok, answer) = run(&dir, &["issue", "block", "web", "2", "--until"]);
    assert_eq!((ok, answer["error"]["code"].clone()), (false, json!("no_time")), "{answer}");
    // A role named at edit, changed with the title, then taken away.
    let role = dir.0.to_str().unwrap();
    let named = issue(&["edit", "web", "3", "--role", role, "--title", "Recount it"]);
    assert_eq!((named["role"].clone(), named["title"].clone()), (json!(role), json!("Recount it")), "{named}");
    assert_eq!(issue(&["edit", "web", "3", "--no-role"])["role"], json!(null));
    // An edit is one: refused for its title, it names no role and marks nothing.
    let (ok, answer) = run(&dir, &["issue", "edit", "web", "3", "--urgent", "--role", role, "--title", " "]);
    assert_eq!((ok, answer["error"]["code"].clone()), (false, json!("no_title")), "{answer}");
    let kept = issue(&["show", "web", "3"]);
    assert_eq!((kept["urgent"].clone(), kept["role"].clone()), (json!(false), json!(null)), "{kept}");
    // A role named at filing is kept on the issue filed.
    let filed = issue(&["add", "web", "Roled", "--body-file", "body", "--role", role, "--waiting-for-human"]);
    assert_eq!(filed["role"], json!(role), "{filed}");
    issue(&["close", "web", "3", "--reason", "only shown"]);
    let wall = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
    let before = wall();
    let note = issue(&["comment", "web", "1", "a note"])["comments"][0].clone();
    assert_eq!(note["text"], "a note");
    // The binary's clock is the system's.
    let at = note["at"].as_i64().unwrap();
    assert!((before..=wall()).contains(&at), "{at} not within the call");
    assert_eq!(issue(&["wait-for-human", "web", "1", "--why", "later"])["status"], "waiting_for_human");
    assert_eq!(issue(&["ready", "web", "1"])["status"], "ready");
    assert_eq!(issue(&["start-over", "web", "1", "--why", "again"])["discarded"], false, "it had no worker");
    let closed = issue(&["close", "web", "2", "--reason", "dup"]);
    assert_eq!((closed["status"].clone(), closed["reason"].clone()), (json!("closed"), json!("dup")));
    let (ok, workers) = run(&dir, &["workers"]);
    assert_eq!((ok, workers["workers"].clone(), workers["cursor"].is_string()), (true, json!([]), true), "{workers}");
    assert_eq!(run(&dir, &["outbox"]).1["error"]["code"], "no_session", "the watch has no session yet");
}

/// A worker's id, as its session's environment holds it.
const WORKER: &str = "00000000-0000-0000-0000-000000000001";

#[test]
fn issue_wait_exits_with_where_its_issues_ended() {
    let dir = Dir::new();
    sh(
        &dir.0,
        "git init -q -b main seed && cd seed && git commit -q --allow-empty -m start && cd .. && git clone -q seed web",
    );
    assert!(run(&dir, &["checkout", "add", "web", dir.0.join("web").to_str().unwrap()]).0);
    assert!(
        run(&dir, &["issue", "add", "web", "Ask", "--body-file", "body", "--waiting-for-human", "--why", "which?"]).0
    );
    assert!(run(&dir, &["issue", "add", "web", "Drop", "--body-file", "body"]).0);
    assert!(run(&dir, &["issue", "close", "web", "2", "--reason", "not needed"]).0);
    assert!(run(&dir, &["issue", "add", "web", "Open", "--body-file", "body"]).0);
    let waited = |args: &[&str]| {
        let out = bin(&dir).args(["issue", "wait", "web"]).args(args).output_alone().unwrap();
        let answer: Value = serde_json::from_slice(&out.stdout).unwrap();
        (out.status.code(), answer["outcome"].as_str().unwrap_or_default().to_string())
    };
    assert_eq!(waited(&["1"]), (Some(4), "waiting_for_human".into()));
    assert_eq!(waited(&["2"]), (Some(3), "closed".into()));
    assert_eq!(waited(&["3", "--timeout", "0s"]), (Some(5), "timeout".into()));
    assert_eq!(waited(&["1", "--until", "closed", "--timeout", "0s"]), (Some(5), "timeout".into()));
}

#[test]
fn a_refusal_exits_one_with_its_code() {
    let dir = Dir::new();
    let (ok, answer) = run(&dir, &["issue", "show", "web", "1"]);
    assert!(!ok);
    assert_eq!(answer["error"]["code"], "no_issue");
    // The owner's commands of the line and the queue reach the app: refused here.
    let owner: [&[&str]; 8] = [
        &["promote", "web"],
        &["cut", "web"],
        &["idle", "web"],
        &["hold", "web", "--why", "x"],
        &["unqueue", WORKER],
        &["discard", "/nowhere"],
        &["spent", "web", "3"],
        &["spent", "web", "2..4"],
    ];
    for args in owner {
        let (ok, answer) = run(&dir, args);
        assert!(!ok, "{args:?}");
        let code = match args[0] {
            "unqueue" => "no_entry",
            "discard" => "not_orphaned",
            _ => "no_checkout",
        };
        assert_eq!(answer["error"]["code"], code, "{args:?}");
    }
}

#[test]
fn a_worker_runs_only_worker_commands_and_only_the_watch_runs_watch_commands() {
    let dir = Dir::new();
    let worker = [("FACTORIUM_WORKER", WORKER)];
    // The tracker's reads answer a worker, as they answer the landing's gate
    // a worker's gate run must agree with; every write stays the owner's.
    let (ok, answer) = run_with(&dir, &worker, &["issue", "list"]);
    assert!(ok, "{answer}");
    let (ok, answer) = run_with(&dir, &worker, &["issue", "show", "web", "1", "--brief"]);
    assert_eq!((ok, answer["error"]["code"].clone()), (false, json!("no_issue")), "{answer}");
    // So do the reads that change nothing: a measurement issue asks its worker to read them.
    for read in [&["spent", "--since", "24h"][..], &["doctor"], &["workers"], &["changes", "--limit", "0"]] {
        let (ok, answer) = run_with(&dir, &worker, read);
        assert!(ok, "{read:?}: {answer}");
    }
    // The list of checkouts too: a tool run in a worker (lightbox) reads where each checkout proves.
    let (ok, answer) = run_with(&dir, &worker, &["checkout", "list"]);
    assert_eq!((ok, answer.is_array()), (true, true), "{answer}");
    for write in
        [&["checkout", "remove", "web"][..], &["checkout", "edit", "web", "--no-idle"], &["checkout", "add", "x", "/x"]]
    {
        let (ok, answer) = run_with(&dir, &worker, write);
        assert_eq!((ok, answer["error"]["code"].clone()), (false, json!("guarded")), "{write:?}: {answer}");
    }
    for write in
        [&["issue", "comment", "web", "1", "x"][..], &["issue", "close", "web", "1"], &["issue", "wait", "web", "1"]]
    {
        let (ok, answer) = run_with(&dir, &worker, write);
        assert_eq!((ok, answer["error"]["code"].clone()), (false, json!("guarded")), "{write:?}: {answer}");
    }
    let (ok, answer) = run_with(&dir, &worker, &["issue", "add", "web", "x", "--body-file", "body"]);
    assert!(!ok);
    assert_eq!(answer["error"]["code"], "guarded", "{answer}");
    // `worker file` reaches the app, its body read from the file it names.
    let body = dir.0.join("body.md");
    std::fs::write(&body, "what web#1 left").unwrap();
    let file = [
        "worker",
        "file",
        "web",
        "x",
        "--body-file",
        body.to_str().unwrap(),
        "--blocked-by",
        "web#1@cut",
        "--why",
        "x",
    ];
    let (ok, answer) = run_with(&dir, &worker, &file);
    assert!(!ok);
    assert_eq!(answer["error"]["code"], "no_worker", "{answer}");
    // Each `--why` of `worker file` is placed after its `--blocked-by`, as for `issue add`.
    let twice = [&file[..], &["--blocked-by", "2", "--why", "b", "--why", "c"]].concat();
    let (ok, answer) = run_with(&dir, &worker, &twice);
    assert_eq!((ok, answer["error"]["code"].clone()), (false, json!("why_twice")), "{answer}");
    let into = [&file[..6], &["--into", "2"]].concat();
    let (ok, answer) = run_with(&dir, &worker, &into);
    assert_eq!((ok, answer["error"]["code"].clone()), (false, json!("no_worker")), "{answer}");
    let done_unlanded: &[&str] = &["worker", "done", "--no-landing", "published"];
    for command in [&["worker", "done"][..], done_unlanded, &["worker", "pick-mutants"], &["worker", "review-growth"]] {
        let (ok, answer) = run_with(&dir, &worker, command);
        assert!(!ok);
        assert_eq!(answer["error"]["code"], "no_worker", "{command:?}: a worker command runs for a worker");
    }
    // A comment's text comes from --text, else from stdin; empty, it is refused before the worker is looked up.
    let (ok, answer) = run_with(&dir, &worker, &["worker", "comment", "--text", " "]);
    assert!(!ok);
    assert_eq!(answer["error"]["code"], "no_text", "{answer}");
    let mut cmd = bin(&dir);
    cmd.args(["worker", "comment"]).env("FACTORIUM_WORKER", WORKER);
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn_alone().unwrap();
    child.stdin.take().unwrap().write_all(b"before 12.3s, after 4.1s").unwrap();
    let out = child.wait_with_output().unwrap();
    let answer: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(!out.status.success());
    assert_eq!(answer["error"]["code"], "no_worker", "stdin's text reached the app: {answer}");
    let (ok, answer) = run(&dir, &["watch", "next"]);
    assert!(!ok);
    assert_eq!(answer["error"]["code"], "guarded");
    let watch = [("FACTORIUM_WATCH", "1")];
    let (ok, _) = run_with(&dir, &watch, &["watch", "next"]);
    assert!(ok);
    // The watch's other commands reach the app: refused here, with no round or worker.
    for (args, code) in [
        (&["watch", "report", "--text", "x"][..], "no_round"),
        (&["watch", "restart", WORKER], "no_worker"),
        (&["watch", "tell", WORKER, "x"], "no_worker"),
    ] {
        let (ok, answer) = run_with(&dir, &watch, args);
        assert!(!ok, "{args:?}");
        assert_eq!(answer["error"]["code"], code, "{args:?}: {answer}");
    }
}

/// A worker reads a setting, as a tool run in its session does (frictionfit
/// reads `owner_chat_dir` on each scan), and sets none, not even by an empty
/// value, which unsets a text one. The binary and the guard hook agree.
#[test]
fn a_worker_reads_the_settings_and_sets_none() {
    let dir = Dir::new();
    let worker = ("FACTORIUM_WORKER", WORKER);
    assert!(run(&dir, &["settings", "owner_chat_dir", "/kept"]).0);
    let (ok, all) = run_with(&dir, &[worker], &["settings"]);
    assert!(ok && all.is_array(), "{all}");
    let (ok, one) = run_with(&dir, &[worker], &["settings", "owner_chat_dir"]);
    assert_eq!((ok, &one["value"]), (true, &json!("/kept")), "{one}");
    for line in [
        "factorium settings",
        "factorium settings owner_chat_dir",
        "factorium settings 'owner_chat_dir' 2>/dev/null | jq -r .value",
        "dir=\"$(factorium settings owner_chat_dir 2>&1)\"",
        "factorium settings > all.json",
    ] {
        let (code, said) = guard_shell(line, Some(worker));
        assert_eq!(code, Some(0), "{line}: {said}");
    }
    for (write, line) in [
        (&["owner_chat_dir", "/x"][..], "factorium settings owner_chat_dir /x"),
        (&["owner_chat_dir", ""], "factorium settings owner_chat_dir \"\""),
        (&["owner_chat_dir", ""], "factorium settings owner_chat_dir '' 2>/dev/null"),
        (&["owner_chat_dir", "/x"], "factorium settings owner_chat_dir $(echo /x)"),
        (&["owner_chat_dir", "/x"], "factorium settings owner_chat_dir `echo /x`"),
        (&["--resource", "gpu"], "factorium settings --resource gpu"),
        (&["--resource", "gpu", "--slots", "1"], "factorium settings --resource gpu --slots 1"),
        (&["--resource=gpu", "--remove"], "factorium settings --resource=gpu --remove"),
    ] {
        let (ok, answer) = run_with(&dir, &[worker], &[&["settings"], write].concat());
        assert_eq!((ok, &answer["error"]["code"]), (false, &json!("guarded")), "{write:?}: {answer}");
        let (code, said) = guard_shell(line, Some(worker));
        assert_eq!(code, Some(2), "{line}: {said}");
        for why in [answer["error"]["message"].as_str().unwrap(), &said] {
            assert!(why.contains("`settings <name>`"), "names the read: {why}");
        }
    }
    assert_eq!(run(&dir, &["settings", "owner_chat_dir"]).1["value"], json!("/kept"));
    assert_eq!(run(&dir, &["settings", "--resource", "gpu"]).1["resources"], json!({}));
}

#[test]
fn neither_the_watch_nor_a_worker_stops_the_daemon() {
    let dir = Dir::new();
    for role in [("FACTORIUM_WATCH", "1"), ("FACTORIUM_WORKER", WORKER)] {
        let (ok, answer) = run_with(&dir, &[role], &["stop"]);
        assert!(!ok);
        assert_eq!(answer["error"]["code"], "guarded", "{answer}");
        let why = answer["error"]["message"].as_str().unwrap();
        assert!(why.contains("swaps to a newly installed binary on its own"), "{why}");
    }
}

#[test]
fn the_guard_hook_refuses_a_worker_an_owner_command_and_a_push() {
    let by_tool = |tool: &str, line: &str, role: Option<(&str, &str)>| -> Option<i32> {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_factorium"));
        cmd.args(["guard", "claude-code"]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
        cmd.env_remove("FACTORIUM_WORKER").env_remove("FACTORIUM_WATCH");
        if let Some((name, value)) = role {
            cmd.env(name, value);
        }
        let mut child = cmd.spawn_alone().unwrap();
        let payload = json!({ "tool_name": tool, "tool_input": { "command": line } });
        child.stdin.take().unwrap().write_all(payload.to_string().as_bytes()).unwrap();
        child.wait().unwrap().code()
    };
    let as_role = |line: &str, role: Option<(&str, &str)>| by_tool("Bash", line, role);
    let hook = |line: &str, worker: bool| as_role(line, worker.then_some(("FACTORIUM_WORKER", WORKER)));
    assert_eq!(hook("factorium worker gate", true), Some(0));
    // A worker files a follow-up its issue asks for, but not as the owner does (factorium#169).
    assert_eq!(hook("factorium worker file web follow-up --body-file f --blocked-by web#1@cut", true), Some(0));
    assert_eq!(hook("factorium issue add web follow-up --body-file f", true), Some(2));
    assert_eq!(hook("cd x && factorium issue close web 1", true), Some(2));
    assert_eq!(
        hook("factorium issue show web 1 --brief && factorium issue list", true),
        Some(0),
        "the tracker's reads"
    );
    assert_eq!(hook("factorium issue comment web 1 x", true), Some(2));
    // The reads that change nothing answer a worker too, as a measurement issue asks it to read them.
    assert_eq!(hook("factorium spent --since 24h && factorium doctor", true), Some(0), "the worker's reads");
    assert_eq!(hook("factorium spent factorium 198..222 && factorium workers && factorium changes", true), Some(0));
    assert_eq!(hook("factorium checkout list", true), Some(0), "the list of checkouts");
    assert_eq!(hook("factorium checkout remove web", true), Some(2));
    assert_eq!(hook("factorium decided D1 --overrule x", true), Some(2));
    // Any command's help changes nothing: a worker reads it, but not the command it describes.
    for help in [
        "factorium help settings",
        "factorium settings --help",
        "factorium issue close -h",
        "factorium help",
        "factorium heavy run --help",
    ] {
        assert_eq!(hook(help, true), Some(0), "{help}");
    }
    for owner in
        ["factorium settings owner_chat_dir /x", "factorium worker exclusive -- x && factorium settings -- --help"]
    {
        assert_eq!(hook(owner, true), Some(2), "{owner}");
    }
    assert_eq!(hook("git push origin HEAD", true), Some(2));
    // Only what runs as a command counts: a word that names factorium is no command.
    assert_eq!(hook("cargo test -p factorium && factorium worker exclusive -- make", true), Some(0));
    assert_eq!(hook("which -a factorium; git log --grep push", true), Some(0));
    assert_eq!(hook("FOO=1 /usr/local/bin/factorium promote web", true), Some(2));
    assert_eq!(hook("make | env X=1 factorium cut web", true), Some(2));
    assert_eq!(hook("git -C ../web push", true), Some(2));
    assert_eq!(hook("git -C \"$(pwd)\" push", true), Some(2), "a substitution is a word");
    assert_eq!(hook("$(true) factorium issue close web 1", true), Some(2), "one before the command may be empty");
    assert_eq!(as_role("factorium stop && factorium run", Some(("FACTORIUM_WATCH", "1"))), Some(2), "it refuses");
    // A word with `=` assigns only with a name before it: `--x=1` is the command run.
    assert_eq!(hook("--x=1 factorium issue close web 1", true), Some(0));
    assert_eq!(hook("factorium issue close web 1", false), Some(0), "the owner's own session");
    // The hook judges a factorium line as the command line does, each by its role.
    let watch = Some(("FACTORIUM_WATCH", "1"));
    assert_eq!(as_role("factorium watch report --text done", watch), Some(0));
    assert_eq!(hook("factorium watch report --text done", true), Some(2));
    assert_eq!(as_role("factorium issue close web 1 && git push", watch), Some(0), "the watch acts as the operator");
    // Only the shell tool's command is a shell line: another tool handed a
    // `command` (Codex's `apply_patch`, its patch) runs none.
    let worker = Some(("FACTORIUM_WORKER", WORKER));
    assert_eq!(by_tool("apply_patch", "git push origin HEAD", worker), Some(0));
    // Text inside quotes (a commit message, an `echo`) and a heredoc's body
    // are data, however their lines start: a worker's `git commit -m` was
    // once refused for a line of its message starting with `factorium`.
    for data in [
        "git commit -m \"x\nfactorium builds on y\"",
        "git commit -m 'x\nfactorium builds on y'",
        "echo 'a; git push'",
        "echo \"a && brew install zig\"",
        "echo \"a \\\" ; git push\"",
        "cat > body.md <<'EOF'\nfactorium issue add web x\nEOF\ngit status",
        "cat <<-EOF > f && git add f\n\tgit push\n\tEOF",
        "cat <<EOF | wc -l\nfactorium issue add\nEOF",
        "echo \"$(date) factorium issue add\"",
    ] {
        assert_eq!(hook(data, true), Some(0), "{data}");
    }
    for command in [
        "true && factorium issue add web x",
        "x; git push",
        "$(factorium issue close web 1)",
        "echo \"$(factorium issue close web 1)\"",
        "echo \"`git push`\"",
        "echo 'a'; git push",
        "(cd x && git push)",
        "cat <<'EOF'\nok\nEOF\nfactorium issue add web x",
        "cat <<A <<B\na\nA\nb\nB\ngit push",
        "echo \\'; git push",
    ] {
        assert_eq!(hook(command, true), Some(2), "{command}");
    }
    // Escapes keep the char (or join lines across `\n`), and `#` starts a comment
    // only at the start of a word (so `# ; git push` is ignored, while `a#b; git push` runs).
    let caller = factorium::Caller::Worker(None);
    assert!(caller.may_run_line("echo ok # ; git push").is_ok());
    for command in [
        "git \\push",
        "git \\\npush",
        "# don't\ngit push",
        "echo a#b; git push",
        "echo ''#; git push",
        "cat << EOF\nok\nEOF\ngit push",
        "cat <<\tEOF\nok\nEOF\ngit push",
    ] {
        assert_eq!(caller.may_run_line(command).unwrap_err().code, "guarded", "{command}");
    }
}

/// The guard hook's answer to the shell `line` of a Claude Code session of
/// `role`, its variable (`None`: the owner's): its exit code and what it said.
fn guard_shell(line: &str, role: Option<(&str, &str)>) -> (Option<i32>, String) {
    guard_shell_in(Path::new("."), line, role)
}

/// [`guard_shell`], the guard run in `dir`, as a session's runs in its own.
fn guard_shell_in(dir: &Path, line: &str, role: Option<(&str, &str)>) -> (Option<i32>, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_factorium"));
    cmd.current_dir(dir)
        .args(["guard", "claude-code"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    cmd.env_remove("FACTORIUM_WORKER").env_remove("FACTORIUM_WATCH").envs(role);
    let mut child = cmd.spawn_alone().unwrap();
    let payload = json!({ "tool_name": "Bash", "tool_input": { "command": line } });
    child.stdin.take().unwrap().write_all(payload.to_string().as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    (out.status.code(), String::from_utf8_lossy(&out.stderr).into_owned())
}

/// A worker's `brew install` can build a toolchain from source: it runs in
/// the heavy queue, under `worker exclusive`, never beside it. On 2026-11-26 a
/// worker's `brew install zig` compiled LLVM 22 outside the queue, which read
/// the host as busy and started nothing for 13 min.
#[test]
fn the_guard_hook_sends_a_workers_brew_install_through_the_heavy_queue() {
    let hook = |line: &str, worker: bool| guard_shell(line, worker.then_some(("FACTORIUM_WORKER", WORKER)));
    for line in [
        "brew install zig",
        "brew upgrade",
        "cd x && /opt/homebrew/bin/brew upgrade llvm",
        "HOMEBREW_NO_AUTO_UPDATE=1 brew reinstall zig",
    ] {
        let (code, said) = hook(line, true);
        assert_eq!(code, Some(2), "{line}: {said}");
        assert!(said.contains("factorium worker exclusive -- brew"), "{line}: {said}");
        assert!(said.contains("mise install <tool>@<version>"), "{line}: {said}");
    }
    assert_eq!(hook("factorium worker exclusive -- brew install zig", true).0, Some(0));
    for read_only in ["brew list", "brew info zig", "brew --prefix", "brew search zig", "brew outdated"] {
        assert_eq!(hook(read_only, true).0, Some(0), "{read_only}");
    }
    assert_eq!(hook("brew install zig", false).0, Some(0), "the owner's own session");
}

/// Every session runs as one user, so a match by name or command line reaches
/// the others: on 2026-12-08 a worker's `pkill`, meant for a server of its
/// own, ended six workers' sessions and the watch's. A session ends processes
/// by number.
#[test]
fn the_guard_hook_refuses_a_session_to_end_processes_by_pattern() {
    let sessions = [("FACTORIUM_WORKER", WORKER), ("FACTORIUM_WATCH", "1")];
    for line in [
        // macOS's pkill reads what follows its first pattern as patterns too.
        "pkill -f 'server.py' -u \"$(id -u)\" -n",
        "pkill -f x",
        "killall node",
        "/usr/bin/pkill x",
        "cd a && pkill x",
        "nohup pkill -9 x",
        "echo x | xargs -n1 pkill -f",
        "if true; then pkill x; fi",
        "pkill -u 502",
        "pkill -P 123 x",
        // The P of a signal's name binds to no parent, `-u502` its value.
        "pkill -STOP -u502",
        // All but the children of 123.
        "pkill -v -P 123",
        "kill $(pgrep -f x)",
        "kill -9 \"$(pgrep -f x)\" 2>/dev/null",
        "pgrep -f x | xargs kill",
    ] {
        for role in sessions {
            let (code, said) = guard_shell(line, Some(role));
            assert_eq!(code, Some(2), "{role:?}: {line}: {said}");
            for way in ["echo $! > pidfile", "pgrep -fl <pattern>", "lsof -nP -iTCP:<port>", "`kill <pid>`"] {
                assert!(said.contains(way), "{line}: {said}");
            }
        }
        assert_eq!(guard_shell(line, None).0, Some(0), "the owner's own session: {line}");
    }
    for line in [
        "pkill -P 123",
        "pkill -TERM -P123 2>/dev/null",
        "pkill -9 -g 123 > /dev/null 2>&1",
        "pkill -P $(cat f.pid)",
        "pkill -F f.pid",
        "kill 123",
        "pgrep -fl x",
        "pgrep -fl x; kill 123",
        "pgrep -fl x; kill $(cat f.pid)",
        "pgrep -P 123 | xargs kill",
        "command -v pkill",
        "git commit -m 'x\npkill -f x'",
        "cat > f <<'EOF'\nkillall node\nEOF",
    ] {
        for role in sessions {
            let (code, said) = guard_shell(line, Some(role));
            assert_eq!(code, Some(0), "{role:?}: {line}: {said}");
        }
    }
}

/// Every session shares the host's cores: on one night two workers started
/// `yes` hogs on purpose to reproduce a flake and starved every gate for 25
/// and 49 min (heavy entries 01a265a0, 01a2666e). A session runs the test N times on the host as
/// it is instead.
#[test]
fn the_guard_hook_refuses_a_session_a_cpu_hog_started_on_purpose() {
    let dir = Dir::new();
    std::fs::write(dir.0.join("x.sh"), "#!/bin/sh\nfor i in 1 2; do\n  yes >/dev/null &\ndone\n").unwrap();
    std::fs::write(dir.0.join("calm.sh"), "#!/bin/sh\nyes | head -3\n").unwrap();
    // Over 256 KiB it is a program, not a script: never read, whatever it holds.
    std::fs::write(dir.0.join("big.sh"), format!("#!/bin/sh\nstress-ng --cpu 8\n#{}\n", "x".repeat(256 * 1024)))
        .unwrap();
    let sessions = [("FACTORIUM_WORKER", WORKER), ("FACTORIUM_WATCH", "1")];
    for line in [
        "yes > /dev/null &",
        "yes >/dev/null &",
        "nohup yes 1>/dev/null 2>&1 &",
        "for i in $(seq 18)\ndo yes > /dev/null &\ndone",
        "stress-ng --cpu 8",
        "/usr/local/bin/stress --cpu 4 --timeout 60",
        "sh ./x.sh",
        "bash -e x.sh 36 30",
        "./x.sh",
        "bash -c 'yes > /dev/null &'",
    ] {
        for role in sessions {
            let (code, said) = guard_shell_in(&dir.0, line, Some(role));
            assert_eq!(code, Some(2), "{role:?}: {line}: {said}");
            for way in ["load the shared host on purpose", "factorium worker exclusive --", "settled state"] {
                assert!(said.contains(way), "{line}: {said}");
            }
        }
        assert_eq!(guard_shell_in(&dir.0, line, None).0, Some(0), "the owner's own session: {line}");
    }
    for line in [
        "yes | head -3",
        "yes n | cmd",
        "yes 2>/dev/null | head",
        "sh ./calm.sh",
        "sh ./big.sh",
        "sh ./missing.sh",
        "echo 'yes > /dev/null &'",
        "grep -n stress-ng notes.md",
    ] {
        for role in sessions {
            let (code, said) = guard_shell_in(&dir.0, line, Some(role));
            assert_eq!(code, Some(0), "{role:?}: {line}: {said}");
        }
    }
    // A file over 256 KiB is treated as a program, not a script, even if its body starts a hog.
    let big = dir.0.join("big.sh");
    std::fs::write(&big, format!("#!/bin/sh\nyes >/dev/null &\n# {}\n", "a".repeat(256 * 1024))).unwrap();
    assert!(factorium::Caller::Worker(None).may_run_line(&format!("sh '{}'", big.display())).is_ok());
    // Up to 256 KiB, a script is still read (well past 1280 bytes).
    let padded = dir.0.join("padded.sh");
    std::fs::write(&padded, format!("#!/bin/sh\n# {}\nyes >/dev/null &\n", "a".repeat(2048))).unwrap();
    assert_eq!(
        factorium::Caller::Worker(None).may_run_line(&format!("sh '{}'", padded.display())).unwrap_err().code,
        "guarded"
    );
}

/// The guard lets a call through only when it has read it: a payload it
/// cannot read is refused, with the harness's refused code (factorium#99).
#[test]
fn the_guard_hook_refuses_a_tool_call_it_cannot_read() {
    let guard = |harness: &str, payload: &str| -> (Option<i32>, String) {
        let mut child = Command::new(env!("CARGO_BIN_EXE_factorium"))
            .args(["guard", harness])
            .env("FACTORIUM_WORKER", WORKER)
            .env_remove("FACTORIUM_WATCH")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn_alone()
            .unwrap();
        child.stdin.take().unwrap().write_all(payload.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        (out.status.code(), String::from_utf8_lossy(&out.stderr).into_owned())
    };
    let refused = |h: factorium_harness::Harness, payload: &str| {
        let (code, said) = guard(h.key(), payload);
        assert_eq!(code, Some(h.refused().into()), "{}: {payload}: {said}", h.key());
        assert_ne!(code, Some(0));
        assert!(said.contains("cannot read this tool call"), "{}: {said}", h.key());
    };
    for &h in factorium_harness::Harness::all() {
        for malformed in ["", "{", "not json", "{\"tool_name\": 1}", "{} trailing", "[]"] {
            refused(h, malformed);
        }
    }
    // Grok's two spellings of one field disagree: which one the tool runs is
    // not known, so neither is judged.
    let grok = factorium_harness::Harness::Grok;
    let ls = json!({ "command": "ls" });
    let push = json!({ "command": "git push origin HEAD" });
    let names = json!({ "toolName": "read_file", "tool_name": "run_terminal_command", "toolInput": push });
    refused(grok, &names.to_string());
    let inputs = json!({ "toolName": "run_terminal_command", "toolInput": ls, "tool_input": push });
    refused(grok, &inputs.to_string());
    // A well-formed call that runs no shell line, and a shell line a worker may run, still pass.
    let read = json!({ "toolName": "read_file", "toolInput": { "path": "x" } });
    assert_eq!(guard("grok", &read.to_string()).0, Some(0));
    let same = json!({ "toolName": "run_terminal_command", "tool_name": "run_terminal_command", "toolInput": ls });
    assert_eq!(guard("grok", &same.to_string()).0, Some(0));
    let read = json!({ "tool_name": "Read", "tool_input": { "file_path": "x" } });
    assert_eq!(guard("claude-code", &read.to_string()).0, Some(0));
    // A harness the guard does not know is no reason to let a call by.
    let (code, said) = guard("no-such-harness", &read.to_string());
    assert_eq!(code, Some(2), "{said}");
}

#[test]
fn a_body_from_a_file_or_stdin_comes_back_byte_for_byte() {
    let dir = Dir::new();
    sh(
        &dir.0,
        "git init -q -b main seed && cd seed && git commit -q --allow-empty -m start && cd .. \
         && git clone -q --bare seed remote.git && git clone -q remote.git web",
    );
    let repo = dir.0.join("web");
    assert!(run(&dir, &["checkout", "add", "web", repo.to_str().unwrap()]).0);
    let body = "Based on web 1a2b.\n\nSay \"hi\" and 'bye'.\n\n`code` and $(cat <<'EOF'\nx\nEOF\n) and $HOME\\n\n";
    let file = dir.0.join("body.md");
    std::fs::write(&file, body).unwrap();

    let (ok, added) = run(&dir, &["issue", "add", "web", "From a file", "--body-file", file.to_str().unwrap()]);
    assert!(ok, "{added}");
    let (_, shown) = run(&dir, &["issue", "show", "web", "1"]);
    assert_eq!(shown["body"], body);

    let stdin_body = format!("{body}from stdin\n");
    let mut cmd = bin(&dir);
    cmd.args(["issue", "edit", "web", "1", "--body-file", "-"]);
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn_alone().unwrap();
    child.stdin.take().unwrap().write_all(stdin_body.as_bytes()).unwrap();
    assert!(child.wait_with_output().unwrap().status.success());
    let (_, shown) = run(&dir, &["issue", "show", "web", "1"]);
    assert_eq!(shown["body"], stdin_body.as_str());

    let both = bin(&dir)
        .args(["issue", "edit", "web", "1", "--body", "x", "--body-file", file.to_str().unwrap()])
        .output_alone()
        .unwrap();
    assert!(!both.status.success());
    // A body empty or only whitespace is refused, from stdin as from --body.
    let empty = bin(&dir)
        .args(["issue", "add", "web", "Empty", "--body-file", "-"])
        .stdin(Stdio::null())
        .output_alone()
        .unwrap();
    let answer: Value = serde_json::from_slice(&empty.stdout).unwrap();
    assert_eq!((empty.status.success(), answer["error"]["code"].clone()), (false, json!("no_body")), "{answer}");
    std::fs::write(dir.0.join("blank"), "  ").unwrap();
    let (ok, answer) = run(&dir, &["issue", "add", "web", "Blank", "--body-file", "blank"]);
    assert_eq!((ok, answer["error"]["code"].clone()), (false, json!("no_body")), "{answer}");
    let (ok, answer) = run(&dir, &["issue", "edit", "web", "1", "--body", ""]);
    assert_eq!((ok, answer["error"]["code"].clone()), (false, json!("no_body")), "{answer}");
    let (_, shown) = run(&dir, &["issue", "show", "web", "1"]);
    assert_eq!(shown["body"], stdin_body.as_str(), "the refused edit kept the body");
    let (_, list) = run(&dir, &["issue", "list", "web"]);
    assert_eq!(list.as_array().unwrap().len(), 1, "the refused adds made no issue");
}

fn read_plist(dir: &Dir, xml: &str) -> Value {
    let file = dir.0.join("agent.plist");
    std::fs::write(&file, xml).unwrap();
    let lint = Command::new("plutil").arg("-lint").arg(&file).output_alone().unwrap();
    assert!(lint.status.success(), "{}", String::from_utf8_lossy(&lint.stdout));
    let out = Command::new("plutil").args(["-convert", "json", "-o", "-"]).arg(&file).output_alone().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap()
}

const PROXIES: [(&str, &str); 8] = [
    ("http_proxy", "http://proxy.example/?a=1&b=<two>"),
    ("https_proxy", "http://secure.example"),
    ("all_proxy", "socks5://proxy.example"),
    ("no_proxy", "localhost,127.0.0.1"),
    ("HTTP_PROXY", "http://other.example"),
    ("HTTPS_PROXY", "http://other-secure.example"),
    ("ALL_PROXY", "socks5://other.example"),
    ("NO_PROXY", ".example.org"),
];

#[test]
#[cfg_attr(not(target_os = "macos"), ignore = "plutil, which reads the plist, is macOS's")]
fn the_service_definition_is_a_launchd_agent_that_runs_the_daemon_with_its_path() {
    let dir = Dir::new();
    let bin = dir.0.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let path = format!("{}:/usr/bin:{}:/usr/bin", bin.display(), dir.0.join("gone").display());
    let home = dir.0.to_str().unwrap();
    let mut cmd = self::bin(&dir);
    for (key, _) in PROXIES {
        cmd.env_remove(key);
    }
    let out = cmd.env("PATH", &path).env("HOME", home).args(["service", "show"]).output_alone().unwrap();
    let shown: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(out.status.success(), "{shown}");
    assert_eq!(shown["file"], format!("{home}/Library/LaunchAgents/com.github.sunfmin.factorium.plist"));
    let plist = read_plist(&dir, shown["plist"].as_str().unwrap());
    assert_eq!(plist["Label"], "com.github.sunfmin.factorium");
    assert_eq!(plist["ProgramArguments"], json!([env!("CARGO_BIN_EXE_factorium"), "run"]));
    assert_eq!(plist["KeepAlive"], true, "restarted when it exits");
    assert_eq!(plist["RunAtLoad"], true);
    assert_eq!(plist["LimitLoadToSessionType"], "Background", "a job of user/<uid>, which no desktop session ends");
    let db = dir.0.join("data/factorium/factorium.db");
    assert_eq!(
        plist["EnvironmentVariables"],
        json!({"PATH": format!("{}:/usr/bin", bin.display()), "FACTORIUM_DB": db})
    );
    assert_eq!(plist["StandardErrorPath"], factorium::Data::of(&db).log().to_str().unwrap());

    // Installed and removed with launchctl stubbed to fail: the definition
    // is written, launchd's refusal is the install's, and remove takes it away.
    let (ok, refused) = run(&dir, &["service", "install"]);
    assert!(!ok && refused["error"]["code"] == "launchctl", "{refused}");
    let agent = dir.0.join("home/Library/LaunchAgents/com.github.sunfmin.factorium.plist");
    assert!(agent.exists());
    // Installed, launchd not holding it: the next command tries to load it, and says how it went.
    let out = self::bin(&dir).args(["checkout", "list"]).output_alone().unwrap();
    assert!(out.status.success(), "the command still answers");
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("loading it failed") && said.contains("bootstrap"), "{said}");
    assert!(said.contains("no daemon runs"), "not loaded, so still none runs: {said}");
    // When bootstrap succeeds, stderr reports the loaded target and suppresses "no daemon runs".
    let stub = dir.0.join("stubs/launchctl");
    std::fs::write(&stub, "#!/bin/sh\n[ \"$1\" = bootstrap ] && exit 0\nexit 1\n").unwrap();
    let out = self::bin(&dir).args(["checkout", "list"]).output_alone().unwrap();
    assert!(out.status.success(), "the command still answers");
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("loaded user/") && said.contains("com.github.sunfmin.factorium"), "{said}");
    assert!(!said.contains("no daemon runs"), "revived, so no daemon-down warning: {said}");
    std::fs::write(&stub, "#!/bin/sh\nexit 1\n").unwrap();
    let (ok, removed) = run(&dir, &["service", "remove"]);
    assert!(ok && removed["removed"] == true, "{removed}");
    assert!(!agent.exists());

    // `--session login` shows and writes an Aqua plist, keeping PATH and proxy variables,
    // and plain `service show` follows the installed session.
    let (ok, shown_login) = run_with(&dir, &[PROXIES[0]], &["service", "show", "--session", "login"]);
    assert!(ok && shown_login["session"] == "login", "{shown_login}");
    let login_plist = read_plist(&dir, shown_login["plist"].as_str().unwrap());
    assert_eq!(login_plist["LimitLoadToSessionType"], "Aqua");
    assert_eq!(login_plist["EnvironmentVariables"][PROXIES[0].0], PROXIES[0].1);
    let (ok, refused) = run_with(&dir, &[PROXIES[0]], &["service", "install", "--session", "login"]);
    assert!(!ok && refused["error"]["code"] == "launchctl", "{refused}");
    let (ok, followed) = run(&dir, &["service", "show"]);
    assert!(ok && followed["session"] == "login", "follows installed login plist: {followed}");
    let (ok, override_bg) = run(&dir, &["service", "show", "--session", "background"]);
    assert!(ok && override_bg["session"] == "background", "{override_bg}");
}

#[test]
#[cfg_attr(not(target_os = "macos"), ignore = "plutil, which reads the plist, is macOS's")]
fn the_service_shows_and_installs_the_shells_nonempty_proxy_variables() {
    let dir = Dir::new();
    let mut subset = PROXIES;
    subset[1].1 = "";
    for proxies in [PROXIES, subset] {
        let (ok, shown) = run_with(&dir, &proxies, &["service", "show"]);
        assert!(ok, "{shown}");
        let xml = shown["plist"].as_str().unwrap();
        let plist = read_plist(&dir, xml);
        let env = &plist["EnvironmentVariables"];
        let mut rest = xml;
        for (key, value) in proxies {
            if value.is_empty() {
                assert!(env.get(key).is_none(), "{key}");
            } else {
                assert_eq!(env[key], value, "{key}");
                rest = rest.split_once(&format!("<key>{key}</key>")).expect("proxy keys in order").1;
            }
        }
        // The stub refuses the bootstrap after install writes the file.
        let (_, refused) = run_with(&dir, &proxies, &["service", "install"]);
        assert_eq!(refused["error"]["code"], "launchctl");
        assert_eq!(std::fs::read_to_string(shown["file"].as_str().unwrap()).unwrap(), xml);
    }
}

/// A host whose backend can run commands. Execute the supplied shell line
/// so quoting, priority, exit codes and queue ordering cross the CLI boundary.
fn program_dir() -> Dir {
    let dir = Dir::new();
    let _ = bin(&dir);
    let script = r#"#!/usr/bin/env perl
use JSON::PP;
exit 1 unless shift eq 'terminal' && shift eq 'run';
my %args = @ARGV;
chdir $args{'--dir'} or die $!;
my $out = qx($args{'--command'} 2>&1);
my $code = ($? & 127) ? undef : $? >> 8;
print encode_json({exit_code => $code, timed_out => JSON::PP::false, output => $out});
"#;
    std::fs::write(dir.0.join("stubs/factorium-rex"), script).unwrap();
    dir
}

#[test]
fn a_program_runs_a_heavy_command_with_its_exit_code_and_reads_the_queues_depth() {
    let dir = program_dir();
    let out = bin(&dir).args(["heavy", "run", "--", "sh", "-c", "echo $1; exit 3", "-", "a b"]).output_alone().unwrap();
    let ran: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(3), "{ran}");
    assert_eq!(ran["tail"], "a b", "its words as given: {ran}");
    let nice = crate::fixture::nice_is("-gt", crate::fixture::own_nice());
    let (ok, ran) = run(&dir, &["heavy", "run", "--background", "--", "sh", "-c", &nice]);
    assert!(ok && ran["ok"] == true, "at the priority it stated: {ran}");
    let (ok, depth) = run(&dir, &["heavy", "depth"]);
    assert!(ok, "{depth}");
    assert_eq!((&depth["running"], &depth["waiting"], &depth["entries"]), (&json!(0), &json!(0), &json!([])));
    let (ok, answer) = run_with(&dir, &[("FACTORIUM_WORKER", WORKER)], &["heavy", "depth"]);
    assert!(!ok);
    assert_eq!(answer["error"]["code"], "guarded", "a worker runs `worker exclusive`: {answer}");
}

#[test]
fn a_command_ended_by_a_signal_exits_one() {
    let dir = program_dir();
    let out = bin(&dir).args(["heavy", "run", "--", "exec", "sh", "-c", "kill -TERM $$"]).output_alone().unwrap();
    let ran: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(ran["ok"], false, "{ran}");
    assert_eq!(ran.get("code"), Some(&Value::Null), "{ran}");
    assert_eq!(out.status.code(), Some(1), "{ran}");
}

#[tokio::test]
async fn a_command_cut_short_exits_one_even_when_it_catches_term_and_exits_zero() {
    let dir = Dir::new();
    assert!(run(&dir, &["settings", "memory_free_min", "100"]).0);
    assert!(run(&dir, &["settings", "hold_bound", "0"]).0);
    // Once the trap is installed, queue a waiter that cannot run beside it.
    let line = r#"$SIG{TERM} = sub { exit 0 }; alarm 60; open my $f, ">", "ready" or die; sleep"#;
    let held = bin(&dir)
        .args(["worker", "exclusive", "--", "exec", "perl", "-e", line])
        .stdout(Stdio::piped())
        .spawn_alone()
        .unwrap();
    crate::fixture::until_file(&dir.0.join("ready")).await;
    assert!(run(&dir, &["worker", "exclusive", "--", "true"]).0);
    let out = held.wait_with_output().unwrap();
    let ran: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!((&ran["ok"], &ran["code"]), (&json!(false), &json!(0)), "{ran}");
    assert_eq!(out.status.code(), Some(1), "{ran}");
}

#[test]
fn exclusive_runs_its_words_as_given() {
    let dir = Dir::new();
    let (ok, ran) = run(&dir, &["worker", "exclusive", "--", "printf", "%s|", "", "a b", "it's", "x=1"]);
    assert!(ok, "{ran}");
    assert_eq!(ran["tail"], "|a b|it's|x=1|");
}

#[test]
fn exclusive_runs_at_a_gates_priority_unless_asked_for_background() {
    let dir = Dir::new();
    // The CLI runs at this process's nice value, as a gate would.
    let nice = |op: &str| crate::fixture::nice_is(op, crate::fixture::own_nice());
    let (ok, ran) = run(&dir, &["worker", "exclusive", "--", "sh", "-c", &nice("-eq")]);
    assert!(ok && ran["ok"] == true, "at the gate's priority: {ran}");
    let (ok, ran) = run(&dir, &["worker", "exclusive", "--background", "--", "sh", "-c", &nice("-gt")]);
    assert!(ok && ran["ok"] == true, "below it: {ran}");
}

#[test]
fn a_heavy_command_whose_process_died_holds_nothing_up() {
    let dir = Dir::new();
    // No reading ever has room: only a queue with nothing running starts one.
    assert!(run(&dir, &["settings", "memory_free_min", "100"]).0);
    sh(&dir.0, "mkfifo go");
    let mut held = bin(&dir);
    // `running` once its last process is the one left waiting on the fifo.
    let line = "perl -e 'alarm 20; open my $f, \">\", \"running\"; print $f $$; close $f; exec @ARGV' cat go";
    held.args(["worker", "exclusive", "--", "sh", "-c", line]).current_dir(&dir.0);
    let mut held = held.stdout(Stdio::null()).spawn_alone().unwrap();
    let running = dir.0.join("running");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    // Killed once it noted its command's session, so the kill finds it at
    // the same point however long a loaded host took to get it there.
    let db = rusqlite::Connection::open(dir.0.join("data/factorium/factorium.db")).unwrap();
    let noted = || {
        let runs = "SELECT count(*) FROM events WHERE kind = 'HeavyRuns'";
        running.exists() && db.query_row(runs, [], |r| r.get::<_, i64>(0)).unwrap() > 0
    };
    while !noted() {
        assert!(std::time::Instant::now() < deadline, "the first never ran");
        std::thread::sleep(crate::fixture::LOOK);
    }
    held.kill().unwrap();
    held.wait().unwrap();

    let mut next = bin(&dir);
    // Green only if nothing of the dead one's is left as it starts (a zombie has ended).
    let pid = std::fs::read_to_string(&running).unwrap();
    let left = format!("case $(ps -o stat= -p {pid}) in ''|Z*) ;; *) exit 1 ;; esac");
    next.args(["worker", "exclusive", "--", "sh", "-c", &left]);
    let mut next = next.stdout(Stdio::null()).spawn_alone().unwrap();
    let ended = loop {
        if let Some(status) = next.try_wait().unwrap() {
            break Some(status);
        }
        if std::time::Instant::now() > deadline {
            next.kill().unwrap();
            break None;
        }
        std::thread::sleep(crate::fixture::LOOK);
    };
    assert!(ended.is_some_and(|s| s.success()), "the dead one's entry held it up, or its command ran on beside it");
}

/// factorium#193: a waiter that gives up (killed while it waits, as a
/// harness ends a command past its timeout) and asks again within the keep
/// bound takes back the place it had, ahead of one queued after its first ask.
#[test]
fn a_waiter_that_gave_up_and_asks_again_starts_before_one_queued_after_it() {
    let dir = program_dir();
    // No reading ever has room: one starts only when nothing runs, oldest first.
    assert!(run(&dir, &["settings", "memory_free_min", "100"]).0);
    sh(&dir.0, "mkfifo go");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let db = rusqlite::Connection::open_with_flags(
        dir.0.join("data/factorium/factorium.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let until_queued = |n: i64| {
        let queued = "SELECT count(*) FROM events WHERE kind = 'HeavyQueued'";
        while db.query_row(queued, [], |r| r.get::<_, i64>(0)).unwrap() < n {
            assert!(std::time::Instant::now() < deadline, "{n} never queued");
            std::thread::sleep(crate::fixture::LOOK);
        }
    };
    let ask = |line: &str| {
        let mut cmd = bin(&dir);
        cmd.args(["heavy", "run", "--", "sh", "-c", line]).current_dir(&dir.0).stdout(Stdio::null());
        cmd.spawn_alone().unwrap()
    };
    // It holds the queue until the fifo is written.
    let mut held = ask("perl -e 'alarm 20; open my $f, \">\", \"running\"; exec @ARGV' cat go");
    while !dir.0.join("running").exists() {
        assert!(std::time::Instant::now() < deadline, "the first never ran");
        std::thread::sleep(crate::fixture::LOOK);
    }
    let mut gave_up = ask("echo first >> log");
    until_queued(2);
    let mut after = ask("echo after >> log");
    until_queued(3);
    gave_up.kill().unwrap();
    gave_up.wait().unwrap();
    let mut again = ask("echo first >> log");
    until_queued(4);
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NONBLOCK: fails until `cat` has the fifo open for reading.
        let open = || std::fs::OpenOptions::new().write(true).custom_flags(0x0004).open(dir.0.join("go"));
        while open().is_err() {
            assert!(std::time::Instant::now() < deadline, "the first never read the fifo");
            std::thread::sleep(crate::fixture::LOOK);
        }
    }
    for child in [&mut held, &mut again, &mut after] {
        while child.try_wait().unwrap().is_none() {
            if std::time::Instant::now() > deadline {
                child.kill().unwrap();
            }
            std::thread::sleep(crate::fixture::LOOK);
        }
    }
    let log = std::fs::read_to_string(dir.0.join("log")).unwrap_or_default();
    assert_eq!(log, "first\nafter\n", "asked again, it starts before the one queued after its first ask");
}

/// A `factorium run` a test started, ended however the test ends (panicked
/// or killed tests once left daemons ticking for hours under launchd). It runs in a process group led by its watch, an `sh`
/// that reads a pipe only this test process holds and, once that closes,
/// SIGKILLs the group (itself, the daemon, and what the daemon started in
/// it). The pipe closes when this is dropped (a panic included) and when
/// the kernel ends the test process (SIGKILL): neither leaves a daemon
/// ticking under launchd.
struct Daemon {
    child: std::process::Child,
    watch: std::process::Child,
}

impl Daemon {
    fn spawn(cmd: &mut Command) -> Daemon {
        use std::os::unix::process::CommandExt;
        let watch = Command::new("sh")
            .args(["-c", "cat >/dev/null; kill -KILL 0"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .process_group(0)
            .spawn_alone()
            .unwrap();
        let group = i32::try_from(watch.id()).unwrap();
        let child = cmd.process_group(group).spawn_alone();
        Daemon { child: child.unwrap(), watch }
    }

    /// The process group it runs in: its watch's pid.
    fn group(&self) -> u32 {
        self.watch.id()
    }

    /// Waits for it to exit; answers what it printed on the pipes it has.
    fn wait_with_output(&mut self) -> std::process::Output {
        use std::io::Read;
        let mut stdout = Vec::new();
        if let Some(mut o) = self.child.stdout.take() {
            o.read_to_end(&mut stdout).unwrap();
        }
        let mut stderr = Vec::new();
        if let Some(mut e) = self.child.stderr.take() {
            e.read_to_end(&mut stderr).unwrap();
        }
        std::process::Output { status: self.child.wait().unwrap(), stdout, stderr }
    }
}

impl std::ops::Deref for Daemon {
    type Target = std::process::Child;
    fn deref(&self) -> &std::process::Child {
        &self.child
    }
}

impl std::ops::DerefMut for Daemon {
    fn deref_mut(&mut self) -> &mut std::process::Child {
        &mut self.child
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        drop(self.watch.stdin.take());
        let _ = self.watch.wait();
        let _ = self.child.wait();
    }
}

/// Whether a process `pid` lives, or (`-pgid`) any of group `pgid`, as
/// `kill -0` sees it.
fn alive(pid: &str) -> bool {
    Command::new("kill").args(["-0", "--", pid]).stderr(Stdio::null()).status_alone().unwrap().success()
}

/// Waits until none of `pids` (a group's as `-<group>`) is alive, each told to end already: one
/// killed may still be exiting. Fails if one runs 10 s on.
fn until_gone(pids: &[&str]) {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while let Some(pid) = pids.iter().find(|p| alive(p)) {
        assert!(std::time::Instant::now() < until, "{pid} is alive 10s after its test ended");
        std::thread::sleep(crate::fixture::LOOK);
    }
}

/// `sh -c line` as [`bin`] runs the binary: on its database, environment
/// and directory, the binary named `$F`.
fn in_shell(dir: &Dir, line: &str) -> Command {
    let b = bin(dir);
    let mut shell = Command::new("sh");
    shell.args(["-c", line]).env("F", b.get_program()).current_dir(&dir.0);
    for (k, v) in b.get_envs() {
        match v {
            Some(v) => shell.env(k, v),
            None => shell.env_remove(k),
        };
    }
    shell
}

/// Starts the daemon on `dir`, its `ps` one that counts: each tick reads the
/// host's processes through it.
fn ticking(dir: &Dir) -> Daemon {
    counting_ps(dir);
    Daemon::spawn(bin(dir).arg("run").stdout(Stdio::piped()))
}

/// Puts a `ps` that counts its calls first on `dir`'s PATH, as [`until_tick`] reads them.
fn counting_ps(dir: &Dir) {
    let calls = dir.0.join("stubs/ps.calls");
    let ps = format!("#!/bin/sh\necho >> '{}'\nexec /bin/ps \"$@\"\n", calls.display());
    let _ = bin(dir);
    std::fs::write(dir.0.join("stubs/ps"), ps).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir.0.join("stubs/ps"), std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// The children of process `parent` that are zombies, as `ps` lists them.
fn zombies_of(parent: u32) -> Vec<u32> {
    let out = Command::new("/bin/ps").args(["-ax", "-o", "pid=,ppid=,stat="]).output_alone().unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let w: Vec<&str> = l.split_whitespace().collect();
            let zombie = w.get(1)?.parse() == Ok(parent) && w.get(2)?.starts_with('Z');
            zombie.then(|| w[0].parse().ok()).flatten()
        })
        .collect()
}

/// What the daemon takes from the process that execs it. Its children: a swap to a new binary
/// leaves it, the same pid, those the image before it started and was still running (two
/// listeners, a gate), with no handle left to wait on them; each is reaped as it ends, never
/// left its zombie (80 of them stood under one on 2026-12-07). And its open-files limit:
/// launchd's soft 256, which a tick's parallel fetches and backend calls ran past (`Too many
/// open files` stopped a landing on 2026-12-15). Its first tick's `ps` inherits the hard limit,
/// capped on macOS at `kern.maxfilesperproc`. An uncapped "unlimited" would also pass a check
/// for more than 256.
#[test]
fn a_daemon_reaps_the_children_it_inherits_and_raises_its_soft_open_files_limit() {
    let dir = Dir::new();
    assert!(run(&dir, &["settings", "tick_every", "600"]).0);
    counting_ps(&dir);
    let stub = dir.0.join("stubs/ps");
    let seen = dir.0.join("stubs/ps.nofile");
    // Its limit first: a call is counted once its limit is written.
    let counts = std::fs::read_to_string(&stub).unwrap();
    let limit_too = counts.replacen('\n', &format!("\nulimit -n >> '{}'\n", seen.display()), 1);
    std::fs::write(&stub, limit_too).unwrap();
    let line = r#"ulimit -H -n > hard && ulimit -S -n 256 && { sleep 0 & sleep 0 & exec "$F" run; }"#;
    let mut daemon = Daemon::spawn(in_shell(&dir, line).stdout(Stdio::null()).stderr(Stdio::null()));
    until_tick(&dir, &mut daemon, 1);
    // A child the daemon itself waits on is a zombie for a moment at most: the
    // look is taken again until one finds none.
    let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !zombies_of(daemon.id()).is_empty() {
        assert!(std::time::Instant::now() < until, "zombies of the daemon: {:?}", zombies_of(daemon.id()));
        std::thread::sleep(crate::fixture::LOOK);
    }
    assert!(run(&dir, &["stop"]).0);
    ended_in_order(&dir, daemon);
    let said = std::fs::read_to_string(&seen).unwrap();
    let files = |s: &str| match s.trim() {
        "unlimited" => u64::MAX,
        n => n.parse::<u64>().unwrap(),
    };
    let want = files(&std::fs::read_to_string(dir.0.join("hard")).unwrap());
    #[cfg(target_os = "macos")]
    let want = {
        let cap = Command::new("/usr/sbin/sysctl").args(["-n", "kern.maxfilesperproc"]).output_alone().unwrap();
        assert!(cap.status.success(), "{cap:?}");
        want.min(files(std::str::from_utf8(&cap.stdout).unwrap()))
    };
    let limit = files(said.lines().next().unwrap());
    assert!(limit > 256, "the soft limit its child had: {said}");
    assert_eq!(limit, want, "the soft limit its child had: {said}");
}

/// Until the daemon [`ticking`] on `dir` starts its tick number `ticks`,
/// however long a loaded host takes it there: no deadline, as a starved
/// daemon at background priority is slow, not stuck (factorium#183). One
/// that ends first fails it at once; a hang is the runner's to name.
fn until_tick(dir: &Dir, daemon: &mut Daemon, ticks: usize) {
    let calls = dir.0.join("stubs/ps.calls");
    while std::fs::read_to_string(&calls).map_or(0, |c| c.lines().count()) < ticks {
        let gone = daemon.try_wait().unwrap();
        assert!(gone.is_none(), "the daemon did not keep ticking: {gone:?}");
        std::thread::sleep(crate::fixture::LOOK);
    }
}

/// Runs the daemon on `dir` until it starts its tick number `ticks`, then
/// `stop`s it, as `stop` must; answers what it printed.
fn daemon_for(dir: &Dir, ticks: usize) -> std::process::Output {
    let mut daemon = ticking(dir);
    until_tick(dir, &mut daemon, ticks);
    let (ok, stopped) = run(dir, &["stop"]);
    if stopped["stopped"] != true {
        let _ = daemon.kill();
    }
    assert!(ok && stopped["pid"] == daemon.id(), "{stopped}");
    ended_in_order(dir, daemon)
}

/// Waits, as [`until_tick`] does, for a daemon sent SIGTERM or SIGINT: it
/// exits 0, as a normal return from main, and its pid file is gone.
fn ended_in_order(dir: &Dir, mut daemon: Daemon) -> std::process::Output {
    let out = daemon.wait_with_output();
    assert!(out.status.success(), "{:?}: {}", out.status, String::from_utf8_lossy(&out.stderr));
    let pid = dir.0.join("data/factorium/daemon.pid");
    assert!(!pid.exists(), "{} stays", pid.display());
    out
}

#[test]
fn a_daemon_sent_sigint_between_ticks_ends_in_order() {
    let dir = Dir::new();
    // A long wait between ticks: the signal ends it, not its next tick.
    assert!(run(&dir, &["settings", "tick_every", "600"]).0);
    // Signalled once its first tick began: in it or in the wait after it,
    // whichever a loaded host makes it, it ends after that one tick.
    let mut daemon = ticking(&dir);
    until_tick(&dir, &mut daemon, 1);
    assert!(Command::new("kill").args(["-INT", &daemon.id().to_string()]).status_alone().unwrap().success());
    let out = ended_in_order(&dir, daemon);
    let said: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(said["stopped"], true, "{said}");
    assert_eq!(said["ticks"], 1, "{said}");
}

#[test]
fn run_ticks_quietly_until_stop_ends_it() {
    let dir = Dir::new();
    assert!(run(&dir, &["settings", "tick_every", "1"]).0);
    // Ticks with nothing to do, past the first (which looks), each done
    // once the next one starts.
    let out = daemon_for(&dir, 3);
    // Its only words are its answer at the end: a tick that did nothing prints nothing.
    let said: Value = serde_json::from_slice(&out.stdout).expect("one answer, no tick lines");
    assert_eq!(said["stopped"], true, "{said}");
}

#[test]
fn the_daemon_looks_for_the_programs_of_stablehand_s_commands_on_its_path_at_its_start() {
    let dir = Dir::new();
    // One not on its PATH, one there but not to be run, one a directory.
    let stubs = dir.0.join("stubs");
    let _ = bin(&dir);
    std::fs::write(stubs.join("notrun"), "#!/bin/sh\n").unwrap();
    std::fs::create_dir_all(stubs.join("adir")).unwrap();
    let commands = r#"{"commands":{"claude-code":"nosuch-program","codex":"notrun","pi":"adir"}}"#;
    let script = format!("#!/bin/sh\ncase \"$1 $2\" in 'command show') echo '{commands}' ;; *) exit 1 ;; esac\n");
    std::fs::write(stubs.join("stablehand"), script).unwrap();
    // The kit keeps no commands: they are stablehand's.
    let refused = bin(&dir).args(["kit", "set", "claude-code=claude"]).output_alone().unwrap();
    let said = String::from_utf8_lossy(&refused.stderr);
    assert!(!refused.status.success() && said.contains("unrecognized subcommand 'set'"), "{said}");
    assert_eq!(run(&dir, &["kit", "show"]).1, serde_json::json!({ "pins": {} }));
    // It looks before its first tick.
    daemon_for(&dir, 1);
    let (_, doctor) = run(&dir, &["doctor"]);
    let mut missing = crate::fixture::keyed(&doctor, "missing:");
    missing.sort();
    assert_eq!(missing, ["adir", "nosuch-program", "notrun"], "git and the stubs are found: {doctor}");
}

#[test]
fn a_program_s_answer_is_read_as_it_printed_it() {
    let dir = Dir::new();
    let _ = bin(&dir);
    let status = r#"{"accounts":[{"name":"team","engine":"claude-code","pace":"steady"}]}"#;
    let script = format!("#!/bin/sh\ncase \"$1\" in status) echo '{status}' ;; *) exit 1 ;; esac\n");
    let stub = dir.0.join("stubs").join("stablehand");
    std::fs::write(&stub, script).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (ok, accounts) = run(&dir, &["accounts"]);
    assert!(ok, "{accounts}");
    assert_eq!(accounts[0]["name"], "team", "{accounts}");
}

/// Doctor that cannot read the store answers that as its one finding,
/// naming the store's error and the data directory, and exits 1.
#[test]
fn doctor_on_a_store_it_cannot_read_answers_that_finding_and_fails() {
    let dir = Dir::new();
    assert!(run(&dir, &["settings", "silent_bound", "1900"]).0);
    let db = dir.0.join("data/factorium/factorium.db");
    rusqlite::Connection::open(&db).unwrap().execute_batch("ALTER TABLE events RENAME COLUMN data TO gone;").unwrap();
    let (ok, doctor) = run(&dir, &["doctor"]);
    assert!(!ok, "{doctor}");
    let what = doctor["findings"][0]["what"].as_str().unwrap_or_default();
    assert!(what.contains("no such column") && what.contains(&*db.parent().unwrap().to_string_lossy()), "{doctor}");
}

/// The built binary, installed in `dir`'s Homebrew as `version` (a copy, as
/// Homebrew installs it), its opt link following it; answers its path.
fn installed(dir: &Dir, version: &str) -> PathBuf {
    let keg = dir.0.join("brew/Cellar/factorium").join(version);
    std::fs::create_dir_all(keg.join("bin")).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_factorium"), keg.join("bin/factorium")).unwrap();
    let opt = dir.0.join("brew/opt/factorium");
    std::fs::create_dir_all(opt.parent().unwrap()).unwrap();
    let _ = std::fs::remove_file(&opt);
    std::os::unix::fs::symlink(&keg, &opt).unwrap();
    let _ = bin(dir);
    let brew = format!("#!/bin/sh\n[ \"$1\" = --prefix ] && echo '{}'\n", opt.display());
    std::fs::write(dir.0.join("stubs/brew"), brew).unwrap();
    keg.join("bin/factorium").canonicalize().unwrap()
}

/// The command a process runs, as `ps` says it.
fn command_of(pid: u32) -> String {
    let out = Command::new("ps").args(["-o", "command=", "-p", &pid.to_string()]).output_alone().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Until `done`, or panics past `secs` (so a daemon that never gets there
/// fails, not hangs), as long as `daemon` lives.
fn within(secs: u64, daemon: &mut Daemon, what: &str, mut done: impl FnMut() -> bool) {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    while !done() {
        assert!(daemon.try_wait().unwrap().is_none(), "the daemon ended before {what}");
        if std::time::Instant::now() > until {
            let _ = daemon.kill();
            panic!("not {what} in {secs}s");
        }
        std::thread::sleep(crate::fixture::LOOK);
    }
}

#[test]
fn a_daemon_that_runs_a_newly_installed_binary_keeps_its_lock_and_a_second_is_refused() {
    let dir = Dir::new();
    assert!(run(&dir, &["settings", "tick_every", "1"]).0);
    let old = installed(&dir, "0.0.9");
    let mut daemon = Command::new(&old);
    for (k, v) in bin(&dir).get_envs() {
        match v {
            Some(v) => daemon.env(k, v),
            None => daemon.env_remove(k),
        };
    }
    let said = std::fs::File::create(dir.0.join("daemon.err")).unwrap();
    let mut daemon = Daemon::spawn(daemon.arg("run").stdout(Stdio::null()).stderr(said));
    let pid = dir.0.join("data/factorium/daemon.pid");
    let me = daemon.id();
    within(60, &mut daemon, "it ran", || std::fs::read_to_string(&pid).is_ok_and(|p| p.trim() == me.to_string()));
    installed(&dir, "0.1.0");
    // It runs the new binary (through the opt link) in its place, as its own pid.
    let link = dir.0.join("brew/opt/factorium/bin/factorium");
    within(120, &mut daemon, "its exec", || command_of(me).starts_with(&*link.to_string_lossy()));
    // The lock came through the exec: it goes on, and holds it.
    std::thread::sleep(std::time::Duration::from_secs(2));
    assert!(daemon.try_wait().unwrap().is_none(), "the new binary was refused its own lock");
    let mut second = Daemon::spawn(bin(&dir).arg("run").stdout(Stdio::piped()).stderr(Stdio::null()));
    let ended = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while second.try_wait().unwrap().is_none() {
        if std::time::Instant::now() > ended {
            let _ = (second.kill(), daemon.kill());
            panic!("a second daemon ran beside the first");
        }
        std::thread::sleep(crate::fixture::LOOK);
    }
    let out = second.wait_with_output();
    let refused: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(!out.status.success(), "{refused}");
    assert_eq!(refused["error"]["message"], format!("a daemon runs already, as pid {me}"), "{refused}");
    let (ok, stopped) = run(&dir, &["stop"]);
    assert!(ok && stopped["pid"] == me, "{stopped}");
    ended_in_order(&dir, daemon);
}

/// What `issue add` says on stderr, its issue added.
fn issue_add_says(dir: &Dir, title: &str) -> String {
    let out = bin(dir).args(["issue", "add", "web", title, "--body-file", "body"]).output_alone().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// No daemon running is doctor's first finding and a line on stderr of the
/// other commands; a running one is neither; one that holds its lock and
/// stopped ticking (hung) is the finding again (factorium#214).
#[test]
fn no_daemon_running_is_doctor_s_first_finding_and_commands_say_so() {
    let dir = Dir::new();
    sh(
        &dir.0,
        "git init -q -b main seed && cd seed && git commit -q --allow-empty -m start && cd .. \
         && git clone -q --bare seed remote.git && git clone -q remote.git web",
    );
    assert!(run(&dir, &["checkout", "add", "web", dir.0.join("web").to_str().unwrap()]).0);
    assert!(run(&dir, &["settings", "tick_every", "1"]).0);
    let first = |doctor: &Value| doctor["findings"][0].clone();

    let (_, doctor) = run(&dir, &["doctor"]);
    assert_eq!(first(&doctor)["key"], "daemon:none", "{doctor}");
    assert!(first(&doctor)["fix"].as_str().unwrap().contains("factorium service install"), "{doctor}");
    assert!(issue_add_says(&dir, "a").contains("no daemon runs"), "issue add warns");

    let mut daemon = ticking(&dir);
    until_tick(&dir, &mut daemon, 2);
    let tick = dir.0.join("data/factorium/daemon.tick");
    let raw = std::fs::read_to_string(&tick).unwrap();
    let (ticked, ticked_awake, ticked_mono) = factorium_domain::daemon::parse_ticked(&raw);
    let ticked = ticked.expect("wall tick written") as u128;
    assert!(ticked_awake.is_some() && ticked_mono.is_some(), "awake and monotonic written: {raw}");
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis();
    assert!(now - ticked < 60_000, "the daemon writes when it ticked: {ticked}, now {now}");
    let (_, doctor) = run(&dir, &["doctor"]);
    assert!(!crate::fixture::finding_keys(&doctor).contains(&"daemon:none".to_string()), "{doctor}");
    assert_eq!(issue_add_says(&dir, "b"), "", "a running daemon: no warning");

    let (ok, stopped) = run(&dir, &["stop"]);
    assert!(ok && stopped["pid"] == daemon.id(), "{stopped}");
    ended_in_order(&dir, daemon);

    // Hold the pid lock ourselves with a stale tick. Suspending a daemon
    // mid-tick can freeze a SQLite writer that doctor and issue add need.
    let mut pid = std::fs::File::create(dir.0.join("data/factorium/daemon.pid")).unwrap();
    pid.try_lock().unwrap();
    write!(pid, "{}", std::process::id()).unwrap();
    std::fs::write(&tick, "0").unwrap();
    let (_, doctor) = run(&dir, &["doctor"]);
    assert_eq!(first(&doctor)["key"], "daemon:none", "{doctor}");
    assert!(first(&doctor)["what"].as_str().unwrap().contains("it hangs"), "{doctor}");
    let said = issue_add_says(&dir, "c");
    assert!(said.contains("it hangs"), "{said}");

    // A live pid that holds no lock (a pid reused since): no daemon.
    drop(pid);
    std::fs::write(&tick, now.to_string()).unwrap();
    let (_, doctor) = run(&dir, &["doctor"]);
    assert!(first(&doctor)["what"].as_str().unwrap().contains("does not hold its lock"), "{doctor}");
}

/// With launchd holding the service loaded and no daemon running, the fix
/// sends the owner to launchd's record of that service and the log, not to
/// installing it again.
#[test]
fn no_daemon_with_the_service_loaded_says_read_launchd_s_last_exit() {
    use factorium_domain::daemon::no_daemon;
    let found = no_daemon("none runs", Some("gui/501/factorium"), "daemon.log");
    assert_eq!(found.key, "daemon:none");
    assert!(found.fix.contains("`launchctl print gui/501/factorium`"), "{}", found.fix);
    assert!(found.fix.contains("daemon.log"), "{}", found.fix);
    assert!(!found.fix.starts_with("`factorium service install`"), "{}", found.fix);
    let unloaded = no_daemon("none runs", None, "daemon.log");
    assert!(unloaded.fix.starts_with("`factorium service install`"), "{}", unloaded.fix);
}

#[test]
fn a_test_that_fails_after_starting_a_daemon_leaves_no_process_behind() {
    let dir = Dir::new();
    assert!(run(&dir, &["settings", "tick_every", "1"]).0);
    let started = std::sync::Mutex::new(None);
    let failed = std::thread::scope(|s| {
        s.spawn(|| {
            let mut daemon = ticking(&dir);
            *started.lock().unwrap() = Some((daemon.id(), daemon.group()));
            until_tick(&dir, &mut daemon, 1);
            panic!("a test fails with its daemon running");
        })
        .join()
    });
    assert!(failed.is_err());
    let (pid, group) = started.into_inner().unwrap().unwrap();
    assert!(!alive(&pid.to_string()), "the daemon {pid} outlived its test");
    until_gone(&[&format!("-{group}")]);
}

/// Where [`a_test_killed_outright_leaves_no_daemon_behind`] starts its test
/// process's daemon.
const KILLED_DIR: &str = "FACTORIUM_TEST_KILLED_DIR";

/// The test process [`a_test_killed_outright_leaves_no_daemon_behind`]
/// kills: starts a daemon on the directory [`KILLED_DIR`] names, writes its
/// pid and group to `started` there once it ticks, and waits to be killed.
/// Run alone (no [`KILLED_DIR`]), it does nothing.
#[test]
#[ignore = "the process a_test_killed_outright_leaves_no_daemon_behind kills"]
fn a_test_process_that_waits_to_be_killed_with_its_daemon_running() {
    let Some(path) = std::env::var_os(KILLED_DIR) else { return };
    let dir = std::mem::ManuallyDrop::new(Dir(PathBuf::from(path)));
    let mut daemon = ticking(&dir);
    until_tick(&dir, &mut daemon, 1);
    let ready = dir.0.join("started.new");
    std::fs::write(&ready, format!("{} {}", daemon.id(), daemon.group())).unwrap();
    std::fs::rename(ready, dir.0.join("started")).unwrap();
    loop {
        std::thread::sleep(std::time::Duration::from_secs(60));
    }
}

/// A test process killed outright (SIGKILL: no Drop runs, as a mutant run or
/// a timed-out exclusive one is ended) leaves no daemon behind: its watch
/// sees the pipe close and ends the daemon's group.
#[test]
fn a_test_killed_outright_leaves_no_daemon_behind() {
    let dir = Dir::new();
    assert!(run(&dir, &["settings", "tick_every", "1"]).0);
    let name = "binary::a_test_process_that_waits_to_be_killed_with_its_daemon_running";
    let mut killed = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", name, "--nocapture"])
        .env(KILLED_DIR, &dir.0)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn_alone()
        .unwrap();
    let started = dir.0.join("started");
    // No deadline for its start, as for `until_tick`: a loaded host is slow.
    let said = loop {
        if let Ok(s) = std::fs::read_to_string(&started) {
            break s;
        }
        assert!(killed.try_wait().unwrap().is_none(), "the test process ended before its daemon ticked");
        std::thread::sleep(crate::fixture::LOOK);
    };
    let (pid, group) = said.split_once(' ').unwrap();
    assert!(alive(pid), "its daemon {pid} runs before the kill");
    killed.kill().unwrap();
    killed.wait().unwrap();
    until_gone(&[pid, &format!("-{group}")]);
}

/// A daemon whose data directory is deleted (its test's `Dir` dropped while
/// it runs, its watch gone with it) ends by itself, between ticks: it has
/// no store left to work on, and nothing else would end it.
#[test]
fn a_daemon_whose_data_directory_is_deleted_ends_by_itself() {
    let dir = Dir::new();
    // A long wait between ticks: the deletion ends it, not its next tick.
    assert!(run(&dir, &["settings", "tick_every", "600"]).0);
    let mut daemon = ticking(&dir);
    until_tick(&dir, &mut daemon, 1);
    let data = dir.0.join("data/factorium");
    // Gone from its path in one step: the live daemon may write there while a
    // removal walks it. What was in it goes with `dir`.
    std::fs::rename(&data, dir.0.join("deleted")).unwrap();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while daemon.try_wait().unwrap().is_none() {
        assert!(std::time::Instant::now() < until, "the daemon runs 30s after {} was deleted", data.display());
        std::thread::sleep(crate::fixture::LOOK);
    }
    let out = daemon.wait_with_output();
    assert!(out.status.success(), "{:?}: {}", out.status, String::from_utf8_lossy(&out.stderr));
    let said: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(said["stopped"], true, "{said}");
    let db = data.join("factorium.db");
    assert!(said["why"].as_str().is_some_and(|w| w.contains(&*db.to_string_lossy())), "{said}");
}

#[test]
fn a_move_goes_through_a_pipe_of_the_three_commands_and_a_broken_pipe_closes_nothing() {
    let dir = Dir::new();
    sh(
        &dir.0,
        "git init -q -b main seed && cd seed && git commit -q --allow-empty -m start && cd .. \
         && git clone -q --bare seed remote.git && git clone -q remote.git web",
    );
    let repo = dir.0.join("web");
    assert!(run(&dir, &["checkout", "add", "web", repo.to_str().unwrap()]).0);
    for title in ["Move me", "Keep me"] {
        assert!(run(&dir, &["issue", "add", "web", title, "--body-file", "body"]).0);
    }
    // One host is both ends of the pipe, so take files it here as web#3.
    let piped = |line: &str| {
        let out = in_shell(&dir, line).output_alone().unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        (out.status.success(), serde_json::from_str::<Value>(&text).unwrap_or_else(|e| panic!("{e}: {text:?}")))
    };
    let (ok, closed) = piped(r#""$F" issue move web 1 | "$F" issue take - | "$F" issue moved web 1 -"#);
    assert!(ok, "{closed}");
    assert_eq!((closed["number"].clone(), closed["issue"]["status"].clone()), (json!(3), json!("closed")), "{closed}");
    assert_eq!(run(&dir, &["issue", "show", "web", "3"]).1["title"], json!("Move me"));

    // The answer is read from stdin with no `-` too; nothing on stdin is no answer.
    let (ok, refused) = piped(r#""$F" issue move web 2 | true | "$F" issue moved web 2"#);
    assert_eq!((ok, refused["error"]["code"].clone()), (false, json!("bad_input")), "{refused}");
    assert_eq!(run(&dir, &["issue", "show", "web", "2"]).1["status"], json!("waiting_for_human"));
}
