//! The manual: every `--help` is agent-help's, assembled from the command
//! line's doc comments, and nothing in it names what is not there.

// The command line itself, as the binary compiles it: its `answer`s are
// the binary's to run, not this test's.
#[allow(dead_code)]
#[path = "../../src/cli.rs"]
mod cli;

use clap::CommandFactory;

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
            if worker.may_run(command, sub).is_ok() {
                allowed.push(line);
            }
        }
    }
    for line in ["spent", "doctor", "issue show", "issue list"] {
        assert!(allowed.iter().any(|a| a == line), "the guard refuses a worker `{line}`: {allowed:?}");
    }
    for line in &allowed {
        assert!(help.contains(&format!("`{line}`")), "`worker --help` does not name `{line}`:\n{help}");
    }
    let refused = |line: &str| -> bool {
        let (command, sub) = line.split_once(' ').unwrap_or((line, ""));
        worker.may_run(command, sub).is_err()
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
