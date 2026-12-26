//! The manual: every `--help` is agent-help's, assembled from the command
//! line's doc comments, and nothing in it names what is not there.

use clap::CommandFactory;
use factorium_domain::goal::Cause;
use factorium_domain::issue::IssueRef;
use factorium_domain::line::CutsHeld;
use factorium_host::fork::Alone as _;

use crate::cli;

#[test]
fn the_manual_is_whole() {
    cli::Cli::command().debug_assert();
    let manual = cli::manual();
    agent_help::check(&manual).unwrap();
    let all = manual.manual().unwrap();
    assert!(!all.contains("{const:"), "{all}");
}

/// A group's `--help` (`factorium issue --help`) lists every visible
/// subcommand of it with its summary, as the top level's lists its
/// commands, so none is found only by probing.
#[test]
fn every_group_s_help_lists_its_subcommands() {
    type Group = (Vec<String>, Vec<String>);
    fn groups(command: &clap::Command, path: &mut Vec<String>, found: &mut Vec<Group>) {
        let subs: Vec<_> = command.get_subcommands().filter(|c| !c.is_hide_set()).collect();
        if !path.is_empty() && !subs.is_empty() {
            found.push((path.clone(), subs.iter().map(|c| c.get_name().to_owned()).collect()));
        }
        for sub in subs {
            path.push(sub.get_name().to_owned());
            groups(sub, path, found);
            path.pop();
        }
    }
    let mut found = Vec::new();
    groups(&cli::Cli::command(), &mut Vec::new(), &mut found);
    assert!(found.iter().any(|(path, _)| path == &["issue"]), "{found:?}");
    let manual = cli::manual();
    for (path, subs) in found {
        let path: Vec<&str> = path.iter().map(String::as_str).collect();
        let help = manual.command_help(&path).unwrap();
        let group = format!("factorium {}", path.join(" "));
        for sub in subs {
            let entry = format!("- `{group} {sub}`: ");
            assert!(help.contains(&entry), "`{group} --help` lacks {entry:?}:\n{help}");
        }
    }
}

/// Every visible leaf command's `--help` has a summary and says what the
/// command answers on success (docs/adr/0026): a help that names no
/// answer, nothing it prints or returns, fails here.
#[test]
fn every_command_s_help_says_what_it_answers() {
    fn leaves(command: &clap::Command, path: &mut Vec<String>, found: &mut Vec<Vec<String>>) {
        let subs: Vec<_> = command.get_subcommands().filter(|c| !c.is_hide_set()).collect();
        if subs.is_empty() && !path.is_empty() {
            found.push(path.clone());
        }
        for sub in subs {
            path.push(sub.get_name().to_owned());
            leaves(sub, path, found);
            path.pop();
        }
    }
    let mut found = Vec::new();
    leaves(&cli::Cli::command(), &mut Vec::new(), &mut found);
    assert!(found.iter().any(|p| p == &["issue", "close"]), "{found:?}");
    let manual = cli::manual();
    let mut silent = Vec::new();
    for path in found {
        let path: Vec<&str> = path.iter().map(String::as_str).collect();
        let help = manual.command_help(&path).unwrap();
        let command = format!("factorium {}", path.join(" "));
        let summary = help.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#'));
        assert!(summary.is_some_and(|s| !s.starts_with("Usage")), "`{command} --help` has no summary:\n{help}");
        let lower = help.to_lowercase();
        if !["answer", "prints", "returns"].iter().any(|w| lower.contains(w)) {
            silent.push(command);
        }
    }
    assert!(silent.is_empty(), "these helps say nothing of what the command answers: {silent:#?}");
}

/// `checkout list --help` names each field of a checkout it answers, one
/// `` - `field` (type): … `` line each, and only those: a field added to the
/// checkout without its line in the help fails here.
#[tokio::test]
async fn checkout_list_s_help_names_each_field_it_answers() {
    let w = crate::fixture::World::new();
    w.checkout("web").await;
    let list = w.app.checkout_list().await.unwrap();
    let row = list.as_array().expect("a JSON array")[0].as_object().expect("an object").clone();
    let mut answered: Vec<&str> = row.keys().map(String::as_str).collect();
    let help = cli::manual().command_help(&["checkout", "list"]).unwrap();
    let mut named: Vec<&str> =
        help.lines().filter_map(|l| l.trim_start().strip_prefix("- `")?.split_once("` (").map(|(f, _)| f)).collect();
    answered.sort();
    named.sort();
    assert_eq!(named, answered, "`checkout list --help` names other fields than it answers:\n{help}");
    assert!(help.contains("remote get-url origin"), "says where its origin is read:\n{help}");
}

/// `worker --help` names each owner command the guard lets a worker run,
/// and the guard lets it run each one named: the help's list and the
/// guard's are kept in step here.
#[test]
fn worker_s_help_names_the_owner_commands_a_worker_runs() {
    let worker = factorium::Caller::Worker(None);
    let help = cli::manual().command_help(&["worker"]).unwrap();
    let mut allowed = Vec::new();
    for top in cli::Cli::command().get_subcommands().filter(|c| !c.is_hide_set()) {
        let name = top.get_name();
        if name == "worker" {
            continue;
        }
        let subs: Vec<_> = top.get_subcommands().map(|c| format!("{name} {}", c.get_name())).collect();
        let lines = if subs.is_empty() { vec![name.to_owned()] } else { subs };
        for line in lines {
            let (command, sub) = line.split_once(' ').unwrap_or((line.as_str(), ""));
            if worker.may_run(command, sub, false).is_ok() {
                allowed.push(line);
            }
        }
    }
    for line in ["spent", "doctor", "settings", "issue show", "issue list"] {
        assert!(allowed.iter().any(|a| a == line), "the guard refuses a worker `{line}`: {allowed:?}");
    }
    for line in &allowed {
        assert!(help.contains(&format!("`{line}`")), "`worker --help` does not name `{line}`:\n{help}");
    }
    let refused = |line: &str| -> bool {
        let (command, sub) = line.split_once(' ').unwrap_or((line, ""));
        worker.may_run(command, sub, false).is_err()
    };
    assert!(refused("issue comment") && refused("issue close"), "a worker writes only its own issue");
}

/// `worker done --help` names its refusal while the worker waits for the
/// watch, and what the worker does then.
#[test]
fn worker_done_s_help_names_its_refusal_while_waiting() {
    let help = cli::manual().command_help(&["worker", "done"]).unwrap();
    for says in ["Refused (`waiting`) while you wait for the watch", "you run done again", "worker escalate"] {
        assert!(help.contains(says), "{says}:\n{help}");
    }
}

/// `settings --help` says what it answers: the fields of each setting (the
/// ones it answers, and only those), `value` null while a text setting is
/// unset with no default, and every text setting named as text.
#[tokio::test]
async fn settings_help_says_what_it_answers() {
    use factorium_domain::settings::{Setting, Text};
    let w = crate::fixture::World::new();
    let help = cli::manual().command_help(&["settings"]).unwrap();
    let shape = help.split_once("Each is `{").and_then(|(_, r)| r.split_once("}`")).expect("the fields").0;
    let mut named: Vec<&str> = shape.split(", ").map(|f| f.trim_matches('"')).collect();
    let all = w.app.settings_set(None, None).await.unwrap();
    assert!(all.is_array(), "with no name, a list: {all}");
    let unset = w.app.settings_set(Some("owner_chat_dir"), None).await.unwrap();
    assert!(unset["value"].is_null(), "an unset text setting with no default: {unset}");
    let mut answered: Vec<&str> = unset.as_object().unwrap().keys().map(String::as_str).collect();
    named.sort();
    answered.sort();
    assert_eq!(named, answered, "`settings --help` names other fields than it answers:\n{help}");
    assert!(help.contains("`null` while it is unset with no default"), "{help}");
    let text = help.split_once("(`unit` `text`: ").and_then(|(_, r)| r.split_once(')')).expect("the text settings").0;
    for t in Text::all() {
        assert!(text.contains(&format!("`{}`", t.name())), "`{}` is not named as text: {text}", t.name());
    }
    for s in Setting::all() {
        assert!(!text.contains(&format!("`{}`", s.name())), "`{}` is named as text: {text}", s.name());
    }
}

/// `heavy run --help` says how a cut's step (or another line move's) holds
/// a resource: the named one alone, never `host`, which the move holds, and
/// within four hold bounds, not the move's `limit`.
#[test]
fn heavy_run_s_help_says_how_a_cut_s_step_holds_a_resource() {
    let help = cli::manual().command_help(&["heavy", "run"]).unwrap();
    for says in ["a `[cut]` step", "never `host`", "four hold bounds", "not the cut's `limit`"] {
        assert!(help.contains(says), "`heavy run --help` does not say {says:?}:\n{help}");
    }
}

/// `help factorium-toml` names each key a `factorium.toml` may hold, under
/// its table, one `` - `key` (type, default): … `` line each, and only those,
/// and its example, which declares every table, is one factorium reads: a key
/// added to the declaration without its line in the help fails here.
#[test]
fn the_help_holds_every_key_of_factorium_toml() {
    use factorium_domain::declared;
    let manual = cli::manual();
    let help = manual.topic_help("factorium-toml").unwrap();
    let examples = agent_help::code_blocks(&manual, "toml");
    let example = examples.iter().find(|b| b.at.contains("factorium-toml")).expect("an example");
    let read = declared::read(Some(&example.code)).unwrap();
    assert!(read.gate.slow.is_some() && !read.gate.left_out.is_empty(), "{read:?}");
    assert!(read.gate.regenerated.iter().any(|r| r.contains('*')), "a glob: {read:?}");

    // Each key as the declaration serializes it, a table's as `table.key`:
    // `left_out`'s own keys are the fits', not the declaration's.
    let mut declares = Vec::new();
    for (key, value) in serde_json::to_value(&read).unwrap().as_object().unwrap() {
        match value.as_object() {
            Some(table) => declares.extend(table.keys().map(|k| format!("{key}.{k}"))),
            None => declares.push(key.clone()),
        }
    }
    let (mut table, mut named) = (String::new(), Vec::new());
    for line in help.lines() {
        if let Some(head) = line.strip_prefix("## ") {
            table = head.trim_matches(['`', '[', ']']).to_owned();
        } else if let Some((key, _)) = line.strip_prefix("- `").and_then(|l| l.split_once("` (")) {
            named.push(if declares.iter().any(|d| d == key) { key.to_owned() } else { format!("{table}.{key}") });
        }
    }
    declares.sort();
    named.sort();
    assert_eq!(named, declares, "`help factorium-toml` names other keys than factorium reads:\n{help}");
    let index = manual.index().unwrap();
    assert!(index.contains("- `factorium help factorium-toml`: "), "found from `--help`:\n{index}");
}

/// `help backend` lists the calls the client makes of a backend, flag for
/// flag, and no others: each method, given the help's own placeholders, is
/// refused and leaves the call it made.
#[test]
fn the_help_holds_every_call_of_the_backend() {
    use factorium_host::{Backend, Changes, Priority, Programs, Said, TerminalRun};
    use std::{path::Path, sync::Mutex, time::Duration};
    #[derive(Default)]
    struct Refusing(Mutex<Vec<String>>);
    impl Programs for Refusing {
        fn run(&self, _: &str, args: &[&str]) -> Said {
            let mut args = args.to_vec();
            // The line is wrapped, its pid's file named anew each run.
            if args[..2] == ["terminal", "run"] {
                *args.last_mut().unwrap() = "<line>";
            }
            self.0.lock().unwrap().push(args.join(" "));
            Said { ok: false, out: r#"{"error":"no"}"#.into(), err: String::new() }
        }
    }
    let said = Refusing::default();
    let (backend, tree) = (Backend::new(&said, "b"), Path::new("<worktree>"));
    let _ = backend.worktree(Path::new("<repo>"), "<name>", "<branch>", "<commit>", "<comment>");
    let _ = (backend.worktrees(), backend.show_as(tree, "<name>"), backend.comment(tree, "<comment>"));
    let _ = (backend.clear(tree), backend.remove(tree, Changes::Discard));
    let _ = backend.open(Path::new("<dir>"), "<title>", "<line>", Some("<group>"));
    let _ = (backend.ready("<handle>"), backend.send("<handle>", "<text>"), backend.press("<handle>", "<key>"));
    let _ = (backend.deliver("<handle>", "<text>", Some("<key>")), backend.screen("<handle>"));
    let _ = (backend.terminals(), backend.close("<handle>"));
    let run = TerminalRun {
        dir: Path::new("<dir>"),
        title: "<title>",
        group: "<group>",
        command: "<line>",
        env: &[],
        limit: Duration::from_secs(1),
        timeout_secs: 1,
        priority: Priority::Normal,
        kept: None,
    };
    let _ = backend.terminal_run(run, &|_| {}, &|| false);
    let mut made = said.0.into_inner().unwrap();
    made.iter_mut().for_each(|call| *call = call.replace("--timeout 1 ", "--timeout <seconds> "));

    let help = cli::manual().topic_help("backend").unwrap();
    let calls = help.lines().filter_map(|l| l.strip_prefix("- `")?.split_once("`: "));
    let mut told: Vec<_> = calls.map(|(call, _)| call.replace(['[', ']'], "")).collect();
    made.sort();
    told.sort();
    assert_eq!(told, made, "`help backend` names other calls than factorium makes:\n{help}");
}

/// `worker done --help` says what to run before it, and what its landing
/// runs; `issue show --help` whose the role it answers is.
#[test]
fn the_help_says_what_comes_before_done_and_whose_a_role_is() {
    let manual = cli::manual();
    let done = manual.command_help(&["worker", "done"]).unwrap();
    for says in ["Before it", "`factorium worker exclusive", "the one full gate of your change", "never required"] {
        assert!(done.contains(says), "`worker done --help` does not say {says:?}:\n{done}");
    }
    let show = manual.command_help(&["issue", "show"]).unwrap();
    let conversation =
        ["`CODEX_THREAD_ID`", "`CLAUDE_CODE_SESSION_ID`", "`ANTIGRAVITY_CONVERSATION_ID`", "read as a person's"];
    for says in [&["`role_from`"], &conversation[..]].concat() {
        assert!(show.contains(says), "`issue show --help` does not say {says:?}:\n{show}");
    }
}

/// `settings --help` lists every setting with its default, as the code has
/// them, so a worker, which may not run `settings`, reads a bound by help.
#[test]
fn settings_help_lists_each_setting_with_its_default() {
    use factorium_domain::settings::{Setting, Text};
    let help = cli::manual().command_help(&["settings"]).unwrap();
    for s in Setting::all() {
        let line = format!("- `{}` ({} {}): {}", s.name(), s.default(), s.unit().name(), s.what());
        assert!(help.contains(&line), "{line}:\n{help}");
    }
    for t in Text::all() {
        let default = t.default().map_or("unset".into(), |d| format!("`{d}`"));
        let line = format!("- `{}` (text, {default}): {}", t.name(), t.what());
        assert!(help.contains(&line), "{line}:\n{help}");
    }
}

/// The fields of `lightbox inbox` that `settings --help` names are those
/// factorium reads: a row of them alone, each its own number, is read whole.
#[test]
fn settings_help_names_the_fields_read_of_lightbox_inbox() {
    use factorium::host::{Host, Lightbox};
    use serde_json::json;
    let help = cli::manual().command_help(&["settings"]).unwrap();
    let reads = help.split_once("## What is read of lightbox").expect("the section").1;
    let reads = reads.split("\n## ").next().unwrap();
    let mut row = json!({ "awaited": [{}] });
    let named = reads.lines().filter_map(|l| l.strip_prefix("- `")?.split_once('`').map(|(f, _)| f));
    for (n, field) in (1..).zip(named) {
        let value = if field == "project" { json!("example.com/web") } else { json!(n) };
        match field.split_once('.') {
            Some(("awaited[]", key)) => row["awaited"][0][key] = value,
            Some((table, key)) => row[table][key] = value,
            None => row[field] = value,
        }
    }
    let w = crate::fixture::World::new();
    w.host.programs.lightbox.lock().unwrap().inbox = vec![row.clone()];
    let read = Lightbox(w.host.programs()).inbox().unwrap_or_default();
    let whole = json!([{
        "project": "example.com/web", "acted": 2, "changed": 3, "texts": 4,
        "awaited": [{ "review": 5, "batch": 6, "since": 7000 }],
    }]);
    assert_eq!(json!(read), whole, "of {row}");
}

/// Each kind of a stuck's `cause` is a line of `goal show`'s help, with
/// every field it answers.
#[test]
fn goal_show_s_help_lists_each_cause_with_its_fields() {
    let help = cli::manual().command_help(&["goal", "show"]).unwrap();
    let (on, through) = (IssueRef::new("web", 1), IssueRef::new("web", 2));
    let (checkout, why) = ("web".to_string(), "why".to_string());
    let held = CutsHeld { on: on.clone(), why: why.clone(), since: 1 };
    for cause in [
        Cause::Unlanded { on: on.clone(), reason: why.clone() },
        Cause::Removed { on: on.clone() },
        Cause::Person { on: on.clone(), why: None },
        Cause::Circle { on: on.clone() },
        Cause::Circled { on, through },
        Cause::Uncut { checkout: checkout.clone(), why },
        Cause::CutHeld { checkout, held },
        Cause::Long { ms: 2, longest: 1, landings: 5 },
    ] {
        let cause = serde_json::json!(cause);
        let (kind, fields) = cause.as_object().unwrap().iter().next().unwrap();
        let line = help.lines().find(|l| l.trim_start().starts_with(&format!("- `{kind}`")));
        let line = line.unwrap_or_else(|| panic!("no line of `{kind}`:\n{help}"));
        for field in fields.as_object().unwrap().keys() {
            assert!(line.contains(&format!("`{field}`")), "`{kind}` does not say `{field}`: {line}");
        }
    }
}

/// What agents read the source for: each in the help of the command or the
/// topic where they looked.
#[test]
fn the_help_says_what_agents_read_the_source_for() {
    let manual = cli::manual();
    let command = |path: &[&str]| manual.command_help(path).unwrap();
    let toml = manual.topic_help("factorium-toml").unwrap();
    for (help, says) in [
        (manual.index().unwrap(), r#"{"error": {"code": "…", "message": "…"}}"#),
        (command(&["issue", "add"]), "Answers it as `issue show` does"),
        (command(&["worker", "gate"]), "factorium help factorium-toml"),
        (command(&["worker", "gate"]), "`recorded: true` and `ran: false`"),
        (command(&["worker", "gate"]), "compare snapshots"),
        (command(&["doctor"]), "landing gates, promotion gates and idle runs"),
        (command(&["doctor"]), "`worker gate` and `worker exclusive` are never measured for leftovers"),
        (command(&["run"]), "`moves`"),
        (command(&["run"]), "A worker whose work landed ends inside the tick, in the move `the landings of web`"),
        (command(&["doctor"]), "for 60 min at most"),
        (command(&["doctor"]), "(`memguard:kills:<kinds>`"),
        (command(&["watch", "next"]), "no command closes one"),
        (manual.index().unwrap(), "`/private/tmp`"),
        (command(&["doctor"]), "Whose an entry is"),
        (command(&["doctor"]), "lsof -nPw -U | grep"),
        (command(&["doctor"]), "`sample` and `spindump`"),
        (command(&["doctor"]), "factorium changes --kind tmp"),
        (command(&["issue", "show"]), "tag --contains <commit>"),
        (command(&["issue", "show"]), "when that status last changed, not the worker's start"),
        (command(&["goal", "show"]), "its worker's start, while it lands too"),
        (command(&["goal", "show"]), "the minutes under way in the `why` beside `cause` both grow at each read"),
        (command(&["issue", "add"]), "runs no hook"),
        (command(&["checkout", "remove"]), "uncommitted changes kept"),
        (command(&["checkout", "remove"]), "`bring_back`"),
        (command(&["checkout", "remove"]), "`checkout add`"),
        (command(&["worker", "exclusive"]), "refused `unqueued`"),
        (command(&["worker", "exclusive"]), "Killing the process that waits for it"),
        (command(&["heavy", "run"]), "Killing the process that waits for it"),
        (command(&["service", "install"]), "login keychain"),
        (command(&["service", "install"]), "no desktop login"),
        (toml.clone(), "the newest 20 runs"),
        (toml.clone(), "its last 60 lines"),
        (toml.clone(), "git submodule update --init"),
        (toml.clone(), "then KILL 2 s later to each one left"),
        (toml.clone(), "the tag `wait` pushed"),
        (toml.clone(), "never stretched"),
        (toml.clone(), "`hold_bound`, 1800 s by default"),
        (toml.clone(), "`FACTORIUM_WORKER`"),
        (toml, "that one's latest cut"),
    ] {
        assert!(help.contains(says), "does not say {says:?}:\n{help}");
    }
}

/// The binary answers every line of the index's topics, and a command's help
/// by `help <command>` as by `--help`; a name that is neither is refused,
/// naming the topics there are.
#[test]
fn help_answers_topics_and_commands_from_the_binary() {
    let dir = crate::fixture::Dir::new();
    let said = |args: &[&str]| {
        let out = crate::fixture::bin(&dir).args(args).output_alone().unwrap();
        (out.status.code(), String::from_utf8(out.stdout).unwrap())
    };
    let (code, topic) = said(&["help", "factorium-toml"]);
    assert!(code == Some(0) && topic.contains("[gate.left_out]"), "{topic}");
    let (code, all) = said(&["help", "all"]);
    assert!(code == Some(0) && all.contains("factorium issue show") && all.contains("[gate.left_out]"), "{all}");
    let same = |by_help: &[&str], by_flag: &[&str]| {
        let (by_help, by_flag) = (said(by_help), said(by_flag));
        assert_eq!((by_help.0, by_help.1.trim_end()), (Some(0), by_flag.1.trim_end()));
    };
    same(&["help"], &["--help"]);
    same(&["help", "idle"], &["idle", "--help"]);
    same(&["help", "issue", "show"], &["issue", "show", "--help"]);
    let (code, refused) = said(&["help", "nope"]);
    let refused: serde_json::Value = serde_json::from_str(&refused).unwrap();
    let message = refused["error"]["message"].as_str().unwrap();
    assert!(code == Some(1) && refused["error"]["code"] == "no_help", "{refused}");
    assert!(message.starts_with("no topic `nope`; the topics are: `factorium-toml`"), "the few first: {refused}");
    assert!(message.contains("`factorium help all`"), "{refused}");
}

/// Two words that name no command are no topic either: `help` says no
/// command is so named, not the topics, and where to search it all.
#[test]
fn help_of_words_naming_no_command_is_refused_without_the_topics() {
    let refused = cli::help(&["issue".into(), "nope".into()]).unwrap_err();
    assert_eq!(refused.code, "no_help", "{refused}");
    assert!(!refused.message.contains("the topics are"), "{refused}");
    assert!(refused.message.contains("nope") && refused.message.ends_with("`factorium help all`"), "{refused}");
}
