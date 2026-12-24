//! The stand-in session each harness writes where its turn is read.

use factorium_harness::{Handed, Harness, Turn, Which};

/// Where the sessions here start: one directory for all of them.
const START: &str = "/start";

/// The session started in [`START`], run in `cwd` and handed `brief`.
fn run(cwd: &str, brief: &str) -> Handed {
    Handed::new(START, cwd, brief)
}

/// The same session, as the readers of its turn know it.
fn handed(cwd: &str, brief: &str) -> Which {
    Which::Handed(run(cwd, brief))
}

/// A fresh, empty directory for one test.
fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("factorium-harness-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[cfg(target_os = "macos")]
#[test]
fn a_session_never_configures_the_host_s_keychain_through_a_link() {
    let root = scratch("linked-keychain");
    let user = root.join("user");
    std::fs::create_dir_all(user.join("Library/Keychains")).unwrap();
    let alias = root.join("alias");
    std::os::unix::fs::symlink(&user, &alias).unwrap();
    assert!(Harness::Agy.prepare_keychain(&user, &alias).is_err());
    for link in [
        "Library/Keychains",
        "Library/Preferences",
        "Library/Preferences/com.apple.security.plist",
        "Library/Keychains/login.keychain-db",
    ] {
        let home = root.join(std::path::Path::new(link).file_name().unwrap());
        let at = home.join(link);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(user.join(link), &at).unwrap();
        assert!(Harness::Agy.prepare_keychain(&user, &home).is_err(), "{link}");
    }
    assert!(!user.join("Library/Preferences").exists());
    assert!(!user.join("Library/Keychains/login.keychain-db").exists());
    // A second name for the user's own keychain file is a link too.
    let key = user.join("Library/Keychains/login.keychain-db");
    std::fs::write(&key, "the user's keychain").unwrap();
    let hard = root.join("hard");
    std::fs::create_dir_all(hard.join("Library/Keychains")).unwrap();
    std::fs::hard_link(&key, hard.join("Library/Keychains/login.keychain-db")).unwrap();
    let why = Harness::Agy.prepare_keychain(&user, &hard).unwrap_err().to_string();
    assert!(why.contains("refusing a linked keychain path"), "{why}");
    assert_eq!(std::fs::read_to_string(&key).unwrap(), "the user's keychain");
    std::fs::remove_dir_all(root).unwrap();
}

/// A keychain path it cannot look at may be a link it cannot see: the start
/// stops before it makes a keychain.
#[cfg(target_os = "macos")]
#[test]
fn a_keychain_path_it_cannot_read_stops_the_start() {
    use std::os::unix::fs::PermissionsExt;
    let root = scratch("unreadable-keychain");
    let home = root.join("kept");
    let prefs = home.join("Library/Preferences");
    std::fs::create_dir_all(&prefs).unwrap();
    std::fs::set_permissions(&prefs, std::fs::Permissions::from_mode(0o000)).unwrap();
    let said = Harness::Agy.prepare_keychain(&root, &home);
    std::fs::set_permissions(&prefs, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(said.unwrap_err().kind(), std::io::ErrorKind::PermissionDenied);
    assert!(!home.join("Library/Keychains/login.keychain-db").exists());
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(target_os = "macos")]
#[test]
fn a_keychain_that_stays_locked_stops_the_start() {
    let root = scratch("locked-keychain");
    let home = root.join("kept");
    let dir = home.join("Library/Keychains");
    std::fs::create_dir_all(&dir).unwrap();
    for args in [&["create-keychain", "-p", "test"][..], &["lock-keychain"]] {
        #[allow(clippy::disallowed_methods)] // harness does not depend on host (docs/adr/0066)
        let out = std::process::Command::new("/usr/bin/security")
            .env("HOME", &home)
            .args(args)
            .arg(dir.join("login.keychain-db"))
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }
    let why = Harness::Agy.prepare_keychain(&root, &home).unwrap_err().to_string();
    assert!(why.contains("unlock-keychain"), "{why}");
    std::fs::remove_dir_all(root).unwrap();
}

/// Kimi Code's index names each worktree's session: the stand-in replaces
/// this worktree's line and keeps the others, a line that is not JSON too,
/// and its turn is read back through it.
#[test]
fn a_kimi_stand_in_names_itself_in_the_index_and_keeps_the_other_lines() {
    let kimi = Harness::read("kimi").unwrap();
    let kept = scratch("kimi-index");
    let home = kimi.home(&kept, None, &kept);
    let other = r#"{"sessionId":"x","sessionDir":"sessions/x","workDir":"/other"}"#;
    let own = r#"{"sessionId":"y","sessionDir":"sessions/y","workDir":"/w/"}"#;
    std::fs::write(kept.join("session_index.jsonl"), format!("not json\n\n{own}\n{other}\n")).unwrap();

    kimi.write_session(&home, &run("/w", "brief"), false, 1_800_000_000).unwrap();

    let index = std::fs::read_to_string(kept.join("session_index.jsonl")).unwrap();
    let lines: Vec<&str> = index.lines().collect();
    assert_eq!(lines[..2], ["not json", other], "{index}");
    assert_eq!(lines.len(), 3, "{index}");
    assert!(lines[2].contains(r#""workDir":"/w""#), "{index}");
    assert_eq!(
        kimi.turn(&home, &handed("/w", "brief")),
        Some(Turn::Closed { since: 1_800_000_000, started: Some(1_800_000_000) })
    );
    let _ = std::fs::remove_dir_all(&kept);
}

/// One JSON object per line, as a harness writes its session file.
fn jsonl(lines: &[serde_json::Value]) -> String {
    lines.iter().map(|line| format!("{line}\n")).collect()
}

/// Codex handed a brief as its goal, started outside the worktree, is that
/// worktree's session by the goal alone: the objective it was typed, and no
/// other brief's, not even one whose path begins it.
#[test]
fn a_codex_session_handed_the_brief_as_its_goal_is_the_worktree_s() {
    use serde_json::json;
    let codex = Harness::read("codex").unwrap();
    let kept = scratch("codex-goal");
    let home = codex.home(&kept, None, &kept);
    let brief = "/briefs/web-1-1.md";
    let start = factorium_harness::Start {
        command: "codex",
        dir: "/start",
        worktree: "/worktree",
        model: None,
        guard: "factorium",
        home: &home,
        user_home: &kept,
        logins: &[],
        env: Vec::new(),
        brief,
        secrets: None,
    };
    let typed = codex.launch(&start).unwrap().typed.unwrap();
    let objective = typed.strip_prefix("/goal ").unwrap();
    let at = 1_790_000_000u64;
    let user = |text: &str| {
        json!({"timestamp": "2026-09-21T14:13:20Z", "type": "response_item",
        "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": text}]}})
    };
    let mut setup = user("# AGENTS.md instructions for /start");
    setup["payload"]["content"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type": "input_text", "text": "<environment_context>...</environment_context>"}));
    let opening = jsonl(&[
        json!({"type": "session_meta", "payload": {"cwd": "/start"}}),
        json!({"type": "event_msg", "payload": {"type": "task_started", "started_at": at}}),
        json!({"type": "response_item", "payload": {"type": "additional_tools", "role": "developer"}}),
        setup,
    ]);
    let file = kept.join("sessions/rollout-t.jsonl");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let which = handed("/worktree", brief);
    let turn = |lines: &[serde_json::Value]| {
        std::fs::write(&file, format!("{opening}{}", jsonl(lines))).unwrap();
        codex.turn(&home, &which)
    };
    let open = Some(Turn::Open { since: at });
    let event =
        json!({"type": "event_msg","payload": {"type": "thread_goal_updated", "goal": {"objective": objective}}});
    assert_eq!(turn(&[event]), open);
    let prefix = handed("/worktree", "/briefs/web-1-1");
    assert_eq!(codex.turn(&home, &prefix), None);
    let quoted = json!({"type": "event_msg", "payload": {"type": "thread_goal_updated",
        "goal": {"objective": format!("quoted: {objective}")}}});
    assert_eq!(turn(&[quoted]), None);
    assert_eq!(turn(&[json!({"type":"event_msg", "payload":{"type":"user_message","message":typed}})]), open);
    let (pointer, _) = objective.split_once(" Mark this goal").unwrap();
    assert_eq!(turn(&[user(pointer)]), open);
    let ended = json!({"type": "event_msg", "payload": {"type": "task_complete", "completed_at": at + 5}});
    let tool = json!({"type": "response_item", "payload": {"type": "function_call_output", "output": typed}});
    for other in [
        tool,
        ended.clone(),
        user("another task"),
        user(&format!("quoted: {typed}")),
        user(&typed.replace(brief, "/other")),
    ] {
        assert_eq!(turn(&[other, user(&typed)]), None);
    }
    assert_eq!(turn(&[user(&format!("{typed} extra"))]), None);
    let restart = "factorium (the watch): continue";
    let mut lines = vec![user(&typed), user(restart)];
    assert_eq!(turn(&[user("# AGENTS.md instructions"), user("<environment_context>"), user(&typed)]), open);
    assert_eq!(turn(&lines), open);
    assert_eq!(codex.turn(&home, &prefix), None);
    assert_eq!(codex.prompted(&home, &prefix, restart, at), Some(false));
    assert_eq!(codex.prompted(&home, &which, restart, at), Some(true));
    assert_eq!(codex.prompted(&home, &which, restart, at + 1), Some(false));
    lines.push(ended);
    assert_eq!(turn(&lines), Some(Turn::Closed { since: at + 5, started: Some(at) }));
    let _ = std::fs::remove_dir_all(&kept);
}

/// The one session file under `dir`, which a stand-in wrote.
fn only_file(dir: &std::path::Path) -> std::path::PathBuf {
    let mut found = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() { dirs.push(path) } else { found.push(path) }
        }
    }
    assert_eq!(found.len(), 1, "{found:?}");
    found.remove(0)
}

/// A Codex turn the owner interrupts ends where Codex wrote it aborted
/// (1_800_000_000 is 2027-01-15T08:00:00Z).
#[test]
fn a_codex_turn_aborted_is_a_turn_ended() {
    let codex = Harness::read("codex").unwrap();
    let kept = scratch("codex-aborted");
    let home = codex.home(&kept, None, &kept);
    codex.write_session(&home, &run("/worktree", "brief"), true, 1_800_000_000).unwrap();
    assert_eq!(codex.turn(&home, &handed("/worktree", "brief")), Some(Turn::Open { since: 1_800_000_000 }));

    let aborted = serde_json::json!({"timestamp": "2027-01-15T08:00:05Z", "type": "event_msg",
                                     "payload": {"type": "turn_aborted", "reason": "interrupted"}});
    let file = only_file(&kept);
    let session = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, format!("{session}{aborted}\n")).unwrap();

    assert_eq!(
        codex.turn(&home, &handed("/worktree", "brief")),
        Some(Turn::Closed { since: 1_800_000_005, started: Some(1_800_000_000) })
    );
    let _ = std::fs::remove_dir_all(&kept);
}

/// pi's turn ends at a reply that stops or errs; a reply that stops for a
/// tool call, and the tool's result, leave it open (1_800_000_000 is 2027-01-15T08:00:00Z).
#[test]
fn a_pi_turn_ends_at_a_reply_that_stops_or_errs_not_at_a_tool_call() {
    use serde_json::json;
    let pi = Harness::read("pi").unwrap();
    let kept = scratch("pi-replies");
    let home = pi.home(&kept, None, &kept);
    pi.write_session(&home, &run("/worktree", "brief"), false, 1_800_000_000).unwrap();
    assert_eq!(
        pi.turn(&home, &handed("/worktree", "brief")),
        Some(Turn::Closed { since: 1_800_000_000, started: Some(1_800_000_000) })
    );
    let file = only_file(&kept);
    let append = |role: &str, stop: Option<&str>, second: u32| {
        let message = json!({"type": "message", "timestamp": format!("2027-01-15T08:00:{second:02}Z"),
                             "message": {"role": role, "stopReason": stop}});
        let session = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, format!("{session}{message}\n")).unwrap();
    };

    append("user", None, 10);
    append("assistant", Some("toolUse"), 11);
    append("toolResult", None, 11);
    assert_eq!(pi.turn(&home, &handed("/worktree", "brief")), Some(Turn::Open { since: 1_800_000_010 }));
    append("assistant", Some("error"), 12);
    assert_eq!(
        pi.turn(&home, &handed("/worktree", "brief")),
        Some(Turn::Closed { since: 1_800_000_012, started: Some(1_800_000_010) })
    );
    let _ = std::fs::remove_dir_all(&kept);
}

#[test]
fn a_pi_turn_takes_only_valid_utc_timestamps() {
    let pi = Harness::read("pi").unwrap();
    let kept = scratch("pi-stamps");
    let home = pi.home(&kept, None, &kept);
    pi.write_session(&home, &run("/w", "brief"), false, 1_800_000_000).unwrap();
    let file = only_file(&kept);
    let mut session = std::fs::read_to_string(&file).unwrap();
    let mut since = 1_800_000_000;
    for (stamp, accepted) in [
        ("2027-01-15T08:00:01.123456789012+00:00", Some(1_800_000_001)),
        ("2027-02-31T00:00:00Z", None),
        ("2027-01-15T08:00:0éZ", None),
        ("2027-01-15T08:00:02.Z", None),
        ("2027-01-15T08:00:02.5aZ", None),
        ("2027-01-15T08:01Z", None),
        ("2027-01-15T08:02:00+09:00", None),
        ("2027-01-15T08:00:60-00:00", Some(1_800_000_060)),
    ] {
        let event = serde_json::json!({"type":"message","timestamp":stamp,"message":{"role":"user"}});
        session.push_str(&format!("{event}\n"));
        std::fs::write(&file, &session).unwrap();
        since = accepted.unwrap_or(since);
        assert_eq!(pi.turn(&home, &handed("/w", "brief")), Some(Turn::Open { since }), "{stamp}");
    }
    let _ = std::fs::remove_dir_all(kept);
}

/// The one session file a stand-in wrote under `root`.
fn written(root: &std::path::Path) -> std::path::PathBuf {
    let mut found = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for e in std::fs::read_dir(&dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                dirs.push(p)
            } else if p.extension().is_some_and(|x| x == "jsonl") {
                found.push(p)
            }
        }
    }
    assert_eq!(found.len(), 1, "{found:?}");
    found.pop().unwrap()
}

/// What a session spent, read as each harness writes it (shapes taken from
/// real session files on this host): Claude Code writes a line per part of
/// a message, each with the whole message's usage, so a message counts
/// once; Codex's events and usage records carry running totals, so the last
/// counts; pi's assistant messages each carry their own; so do agy's answers, cache
/// reads beside input.
#[test]
fn a_session_s_tokens_are_read_as_its_harness_writes_them() {
    use serde_json::json;
    let line = |v: serde_json::Value| format!("{v}\n");
    let cases = [
        (
            "claude-code",
            [
                json!({"type": "assistant", "message": {"id": "m1", "role": "assistant", "content": [{"type": "thinking"}],
                    "usage": {"input_tokens": 2, "cache_creation_input_tokens": 860, "cache_read_input_tokens": 40062, "output_tokens": 151}}}),
                json!({"type": "assistant", "message": {"id": "m1", "role": "assistant", "content": [{"type": "tool_use"}],
                    "usage": {"input_tokens": 2, "cache_creation_input_tokens": 860, "cache_read_input_tokens": 40062, "output_tokens": 151}}}),
                json!({"type": "user", "message": {"role": "user", "content": "go on"}}),
            ],
            (15 + 2 + 860 + 40062, 11 + 151),
        ),
        (
            "codex",
            [
                json!({"type": "event_msg", "payload": {"type": "token_count", "info": {"total_token_usage":
                    {"input_tokens": 24655, "cached_input_tokens": 13440, "output_tokens": 12}}}}),
                json!({"type": "event_msg", "payload": {"type": "token_count", "info": null}}),
                json!({"type": "event_msg", "payload": {"type": "token_count", "info": {"total_token_usage":
                    {"input_tokens": 30000, "cached_input_tokens": 20000, "output_tokens": 40}}}}),
            ],
            (30000, 40),
        ),
        (
            "codex",
            [
                json!({"type": "token_usage_record", "payload": {"thread_token_usage":
                    {"input_tokens": 15, "output_tokens": 11}}}),
                json!({"type": "token_usage_record", "payload": {"usage": {"input_tokens": 6, "output_tokens": 2},
                    "thread_token_usage": {"input_tokens": 21, "cached_input_tokens": 10, "output_tokens": 13,
                        "reasoning_output_tokens": 3, "total_tokens": 34}}}),
                json!({"type": "event_msg", "payload": {"type": "token_count", "info": null}}),
            ],
            (21, 13),
        ),
        (
            "pi",
            [
                json!({"type": "message", "message": {"role": "assistant", "stopReason": "toolUse",
                    "usage": {"input": 7744, "output": 16, "cacheRead": 100, "cacheWrite": 1, "totalTokens": 7861}}}),
                json!({"type": "message", "message": {"role": "user"}}),
                json!({"type": "message", "message": {"role": "assistant", "stopReason": "stop",
                    "usage": {"input": 10, "output": 5, "cacheRead": 0, "cacheWrite": 0}}}),
            ],
            (15 + 7744 + 100 + 1 + 10, 11 + 16 + 5),
        ),
        (
            "agy",
            [
                json!({"type": "PLANNER_RESPONSE", "status": "DONE", "created_at": "2027-01-15T08:00:01Z", "input_tokens": 2166,
                    "cache_read_tokens": 5272, "output_tokens": 204, "tool_calls": [{"name": "run_command", "args": "{}"}]}),
                json!({"type": "GENERIC", "status": "DONE", "created_at": "2027-01-15T08:00:02Z", "content": "Command exited with code 0."}),
                json!({"type": "PLANNER_RESPONSE", "status": "DONE", "created_at": "2027-01-15T08:00:03Z", "input_tokens": 9155,
                    "cache_read_tokens": 0, "output_tokens": 23, "content": "OK"}),
            ],
            (15 + 2166 + 5272 + 9155, 11 + 204 + 23),
        ),
    ];
    for (key, lines, want) in cases {
        let h = Harness::read(key).unwrap();
        let kept = scratch(&format!("spent-{key}"));
        let home = h.home(&kept, None, &kept);
        assert_eq!(h.spent(&home, &run("/w", "/briefs/w-1-1.md")), None, "{key}: no session, nothing said");
        // A stand-in's ended turn spent 15 given and 11 written; the real lines follow it.
        h.write_session(&home, &run("/w", "/briefs/w-1-1.md"), false, 1_800_000_000).unwrap();
        let file = written(&kept);
        let mut text = std::fs::read_to_string(&file).unwrap();
        text.extend(lines.into_iter().map(line));
        std::fs::write(&file, text).unwrap();
        assert_eq!(h.spent(&home, &run("/w", "/briefs/w-1-1.md")), Some(want), "{key}");
        assert_eq!(
            h.spent(&home, &run("/other", "/briefs/other-1-1.md")),
            None,
            "{key}: another session's are not its"
        );
        let _ = std::fs::remove_dir_all(&kept);
    }
    for key in ["dsh", "kimi", "grok"] {
        let h = Harness::read(key).unwrap();
        let kept = scratch(&format!("spent-{key}"));
        let home = h.home(&kept, None, &kept);
        h.write_session(&home, &run("/w", "/briefs/w-1-1.md"), false, 1_800_000_000).unwrap();
        assert_eq!(h.spent(&home, &run("/w", "/briefs/w-1-1.md")), None, "{key}: its files are not read for tokens");
        let _ = std::fs::remove_dir_all(&kept);
    }
}

/// A session file that names the worktree's path without recording its
/// turn (another worktree's, beneath it) spends nothing of the session's.
#[test]
fn a_file_that_only_names_the_worktree_spends_nothing_of_its_session() {
    use serde_json::json;
    let claude = Harness::read("claude-code").unwrap();
    let kept = scratch("spent-decoy");
    let home = claude.home(&kept, None, &kept);
    claude.write_session(&home, &run("/w", "/briefs/w-1-1.md"), false, 1_800_000_000).unwrap();
    let decoy = [
        json!({"type": "user", "cwd": "/w/sub", "isSidechain": false, "timestamp": "2027-01-15T08:00:00Z",
            "message": {"role": "user", "content": "something else"}}),
        json!({"type": "assistant", "cwd": "/w/sub", "message": {"id": "d", "usage": {"input_tokens": 1000, "output_tokens": 1000}}}),
    ];
    // Beside its own, where it started: a directory every session started there shares.
    let dir = kept.join(".claude/projects/-start");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("decoy.jsonl"), decoy.iter().map(|v| format!("{v}\n")).collect::<String>()).unwrap();
    assert_eq!(claude.spent(&home, &run("/w", "/briefs/w-1-1.md")), Some((15, 11)));
    let _ = std::fs::remove_dir_all(&kept);
}

/// Claude Code files a session under the directory it started in, and the
/// tree of every directory's sessions on a host is gigabytes (seen
/// 2026-12-04: 3685 transcripts, 8.9 GB, read whole by each read command
/// for each attempt it reports). A session's files are read in its own
/// start directory's alone: a file in another, though it names the same
/// worktree and brief, is not read.
#[test]
fn a_claude_code_session_is_read_in_its_own_start_directory_alone() {
    let claude = Harness::read("claude-code").unwrap();
    let kept = scratch("spent-start");
    let home = claude.home(&kept, None, &kept);
    let (own, other) =
        (Handed::new("/role/w-1-1", "/w", "/briefs/w-1-1.md"), Handed::new("/role/x", "/w", "/briefs/w-1-1.md"));
    claude.write_session(&home, &own, false, 1_800_000_000).unwrap();
    claude.write_session(&home, &other, false, 1_800_000_000).unwrap();
    let projects = kept.join(".claude/projects");
    let theirs = written(&projects.join("-role-x"));
    std::fs::write(
        &theirs,
        std::fs::read_to_string(&theirs).unwrap().replace("\"output_tokens\":11", "\"output_tokens\":1000"),
    )
    .unwrap();
    assert!(written(&projects.join("-role-w-1-1")).is_file());
    assert_eq!(claude.spent(&home, &own), Some((15, 11)), "its own directory's file alone");
    assert_eq!(claude.spent(&home, &other), Some((15, 1000)), "and the other's alone");
    assert_eq!(claude.spent(&home, &Handed::new("/role/y", "/w", "/briefs/w-1-1.md")), None, "none where none started");
    let _ = std::fs::remove_dir_all(&kept);
}

/// agy keeps every worktree's conversations in one `brain`: a transcript is
/// the session's handed the brief its first brief pointer names. A user's
/// input opens its turn; an answer that calls a tool, and the tool's result,
/// leave it open; one that calls none ends it. `transcript_full.jsonl`, beside
/// it, is not read (shapes from agy 1.5.14; 1_800_000_000 is 2027-01-15T08:00:00Z).
#[test]
fn an_agy_turn_is_read_from_the_transcript_its_brief_opened() {
    use serde_json::json;
    let agy = Harness::read("agy").unwrap();
    let kept = scratch("agy-turn");
    let home = agy.home(&kept, None, &kept);
    let brief = "/briefs/web-1-1.md";
    agy.write_session(&home, &run("/worktree", brief), true, 1_800_000_000).unwrap();
    assert_eq!(agy.turn(&home, &handed("/worktree", brief)), Some(Turn::Open { since: 1_800_000_000 }));
    let file = written(&kept);
    let append = |line: serde_json::Value| {
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, format!("{text}{line}\n")).unwrap();
    };
    let at = |second: u32| format!("2027-01-15T08:00:{second:02}Z");
    append(json!({"type": "GENERIC", "status": "DONE", "created_at": at(2), "content": "Command exited with code 0."}));
    assert_eq!(
        agy.turn(&home, &handed("/worktree", brief)),
        Some(Turn::Open { since: 1_800_000_000 }),
        "a tool's result"
    );
    append(json!({"type": "PLANNER_RESPONSE", "status": "DONE", "created_at": at(3), "content": "Done."}));
    let closed = Some(Turn::Closed { since: 1_800_000_003, started: Some(1_800_000_000) });
    assert_eq!(agy.turn(&home, &handed("/worktree", brief)), closed);
    append(json!({"type": "USER_INPUT", "status": "DONE", "created_at": at(10),
        "content": "<USER_REQUEST>\ngo on\n</USER_REQUEST>"}));
    assert_eq!(
        agy.turn(&home, &handed("/worktree", brief)),
        Some(Turn::Open { since: 1_800_000_010 }),
        "a later prompt"
    );

    assert_eq!(agy.turn(&home, &handed("/worktree", "/briefs/web-1-1")), None, "a brief whose path begins it");
    assert_eq!(agy.turn(&home, &handed("/worktree", "/briefs/web-2-1.md")), None, "another worktree's brief");
    std::fs::rename(&file, file.with_file_name("transcript_full.jsonl")).unwrap();
    assert_eq!(agy.turn(&home, &handed("/worktree", brief)), None, "only the full transcript says it");
    assert_eq!(agy.spent(&home, &run("/worktree", brief)), None);
    let _ = std::fs::remove_dir_all(&kept);
}

/// agy's transcript confirms a prompt only when a `USER_INPUT` line in the
/// transcript opened by this session's brief matches it at or after `since`:
/// never before `since` (even when the file grew later), never for a
/// different prompt or non-user line, and never from another session's
/// transcript in the same kept home.
#[test]
fn an_agy_session_reports_only_prompts_its_own_transcript_took_since_a_time() {
    use serde_json::json;
    let agy = Harness::read("agy").unwrap();
    let kept = scratch("agy-prompted");
    let home = agy.home(&kept, None, &kept);
    let (brief, other) = ("/briefs/web-1-1.md", "/briefs/web-2-1.md");
    let at = 1_800_000_000;
    agy.write_session(&home, &run("/w1", brief), true, at).unwrap();
    agy.write_session(&home, &run("/w2", other), true, at).unwrap();
    assert!(agy.write_took(&home, &run("/w1", brief), "use the v2 API", at + 10).unwrap());
    // A second turn later advances the file's mtime past `at + 11`, so
    // `since = at + 11` exercises `prompted`'s own `created_at` check.
    assert!(agy.write_took(&home, &run("/w1", brief), "follow up", at + 20).unwrap());
    // A planner line carrying `<USER_REQUEST>` is not a user input.
    let w1_file = std::fs::read_dir(kept.join(".gemini/antigravity-cli/brain"))
        .unwrap()
        .flatten()
        .map(|d| d.path().join(".system_generated/logs/transcript.jsonl"))
        .find(|p| std::fs::read_to_string(p).is_ok_and(|t| t.contains(brief)))
        .unwrap();
    let mut text = std::fs::read_to_string(&w1_file).unwrap();
    text.push_str(&format!(
        "{}\n",
        json!({ "type": "PLANNER_RESPONSE", "status": "DONE", "created_at": "2027-01-15T08:00:25Z",
                "content": "<USER_REQUEST>\nfrom planner\n</USER_REQUEST>" })
    ));
    std::fs::write(&w1_file, text).unwrap();
    let mtime = std::time::UNIX_EPOCH + std::time::Duration::from_secs(at + 25);
    std::fs::File::options().write(true).open(&w1_file).unwrap().set_modified(mtime).unwrap();

    assert_eq!(agy.prompted(&home, &handed("/w1", brief), "use the v2 API", at + 10), Some(true));
    assert_eq!(agy.prompted(&home, &handed("/w1", brief), "  use the v2 API  ", at + 9), Some(true));
    assert_eq!(agy.prompted(&home, &handed("/w1", brief), "use the v2 API", at + 11), Some(false), "before since");
    assert_eq!(agy.prompted(&home, &handed("/w1", brief), "something else", at), Some(false), "other prompt");
    assert_eq!(agy.prompted(&home, &handed("/w1", brief), "from planner", at), Some(false), "not a user input");
    assert_eq!(agy.prompted(&home, &handed("/w2", other), "use the v2 API", at), Some(false), "other session");
    assert_eq!(agy.prompted(&home, &handed("/w1", "/briefs/web-1-1"), "use the v2 API", at), Some(false), "prefix");
    let _ = std::fs::remove_dir_all(&kept);
}

/// A tick looks at every live session's files (factorium#221): a second look
/// at a long session file unchanged since reads it not at all, even shut to
/// reading, and still answers its turn and its tokens; once it grows, it is
/// read again and answers what was added.
#[test]
fn a_second_look_at_an_unchanged_session_file_does_not_read_it() {
    use std::os::unix::fs::PermissionsExt;
    let claude = Harness::read("claude-code").unwrap();
    let kept = scratch("unchanged");
    let home = claude.home(&kept, None, &kept);
    let brief = "/briefs/w-1-1.md";
    claude.write_session(&home, &run("/w", brief), true, 1_800_000_000).unwrap();
    let file = written(&kept);
    let output = serde_json::json!({"type": "progress", "cwd": "/w", "isSidechain": false,
        "timestamp": "2027-01-15T08:00:01Z", "toolUseResult": "x".repeat(64 * 1024)});
    let long: String = std::iter::repeat_n(format!("{output}\n"), 480).collect();
    let mut text = std::fs::read_to_string(&file).unwrap();
    text.push_str(&long);
    std::fs::write(&file, &text).unwrap();
    assert!(text.len() > 30_000_000, "{}", text.len());

    let open = Some(Turn::Open { since: 1_800_000_000 });
    let shut = |mode: u32| std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
    let other = "/briefs/w-2-1.md";
    assert_eq!(claude.turn(&home, &handed("/w", brief)), open);
    assert_eq!(claude.spent(&home, &run("/w", brief)), Some((0, 0)));
    assert_eq!(claude.turn(&home, &handed("/w", other)), open, "another session's look at the same file");
    shut(0o000);
    assert!(std::fs::read(&file).is_err(), "the file is shut to reading");
    assert_eq!(claude.turn(&home, &handed("/w", brief)), open, "answered unread");
    assert_eq!(claude.spent(&home, &run("/w", brief)), Some((0, 0)), "answered unread");
    assert_eq!(claude.turn(&home, &handed("/w", other)), open, "answered unread");

    shut(0o644);
    let end = serde_json::json!({"type": "assistant", "cwd": "/w", "isSidechain": false,
        "timestamp": "2027-01-15T08:00:05Z",
        "message": {"id": "m", "stop_reason": "end_turn", "usage": {"input_tokens": 2, "output_tokens": 3}}});
    text.push_str(&format!("{end}\n"));
    std::fs::write(&file, &text).unwrap();
    let closed = Some(Turn::Closed { since: 1_800_000_005, started: Some(1_800_000_000) });
    assert_eq!(claude.turn(&home, &handed("/w", brief)), closed);
    assert_eq!(claude.spent(&home, &run("/w", brief)), Some((2, 3)));
    shut(0o000);
    assert_eq!(claude.turn(&home, &handed("/w", brief)), closed, "the grown file answered unread once read");
    shut(0o644);
    let _ = std::fs::remove_dir_all(&kept);
}

/// Every look at every live session goes through each session file that
/// grew since (seen 2026-12-04: ten transcripts growing under one tree,
/// read whole and searched twice for each live worker, held a core 2.7 s of
/// every 20). A session file only grows: once a look found it names
/// neither a worktree nor its brief, a later look at it grown searches only
/// what was added, and reads it whole only once that names them.
#[test]
fn a_grown_session_file_that_named_another_session_is_searched_only_where_it_grew() {
    use std::io::{Seek, SeekFrom, Write};
    let claude = Harness::read("claude-code").unwrap();
    let (kept, theirs) = (scratch("grown"), scratch("grown-theirs"));
    let (home, their_home) = (claude.home(&kept, None, &kept), claude.home(&theirs, None, &theirs));
    let (brief, other) = ("/briefs/a-1-1.md", "/briefs/b-1-1.md");
    claude.write_session(&home, &run("/wa", brief), true, 1_800_000_000).unwrap();
    claude.write_session(&their_home, &run("/wb", other), true, 1_800_000_000).unwrap();
    let (file, b) = (written(&kept), std::fs::read_to_string(written(&theirs)).unwrap());
    assert_eq!(claude.turn(&home, &handed("/wb", other)), None, "it names /wa alone");
    // A line of /wa's as long as /wb's session, which will be written over it.
    let line = |len: usize| wa_line(len, "");
    // Then one more, where a look at what was added starts searching back from.
    let padding = line(b.len()) + &line(200);
    let at = std::fs::metadata(&file).unwrap().len();
    std::fs::OpenOptions::new().append(true).open(&file).unwrap().write_all(padding.as_bytes()).unwrap();
    assert_eq!(claude.turn(&home, &handed("/wb", other)), None, "grown by /wa's lines, it names /wa alone");

    // Written over what was read, which a session file never is, and grown by a line of /wa's.
    let mut f = std::fs::OpenOptions::new().write(true).open(&file).unwrap();
    f.seek(SeekFrom::Start(at)).unwrap();
    f.write_all(b.as_bytes()).unwrap();
    f.seek(SeekFrom::End(0)).unwrap();
    f.write_all(line(200).as_bytes()).unwrap();
    assert_eq!(claude.turn(&home, &handed("/wb", other)), None, "what was read is not searched again");

    let open = Some(Turn::Open { since: 1_800_000_000 });
    f.write_all(b.as_bytes()).unwrap();
    assert_eq!(claude.turn(&home, &handed("/wb", other)), open, "grown by what names /wb, it is read whole");
    assert_eq!(claude.turn(&home, &handed("/wa", brief)), open, "its own session's look reads it whole");
    let _ = std::fs::remove_dir_all(&kept);
    let _ = std::fs::remove_dir_all(&theirs);
}

/// A line of /wa's session `len` bytes long, its newline in, ending with
/// `tail` in place of its end when that is given.
fn wa_line(len: usize, tail: &str) -> String {
    let empty = serde_json::json!({"type": "progress", "cwd": "/wa", "pad": ""}).to_string();
    let line = format!(
        "{}\n",
        serde_json::json!({"type": "progress", "cwd": "/wa", "pad": "x".repeat(len - empty.len() - 1)})
    );
    if tail.is_empty() { line } else { format!("{}{tail}", &line[..len - tail.len()]) }
}

/// A grown session file is searched only where it grew while it stays the
/// file that was read: one that got shorter on its inode was written anew,
/// and is read whole.
#[test]
fn a_session_file_written_anew_shorter_is_read_whole() {
    use std::io::Write;
    let claude = Harness::read("claude-code").unwrap();
    let (kept, theirs) = (scratch("anew"), scratch("anew-theirs"));
    let (home, their_home) = (claude.home(&kept, None, &kept), claude.home(&theirs, None, &theirs));
    let other = "/briefs/b-1-1.md";
    claude.write_session(&home, &run("/wa", "/briefs/a-1-1.md"), true, 1_800_000_000).unwrap();
    claude.write_session(&their_home, &run("/wb", other), true, 1_800_000_000).unwrap();
    let (file, b) = (written(&kept), std::fs::read_to_string(written(&theirs)).unwrap());
    std::fs::OpenOptions::new().append(true).open(&file).unwrap().write_all(wa_line(300, "").as_bytes()).unwrap();
    assert_eq!(claude.turn(&home, &handed("/wb", other)), None, "it names /wa alone");

    std::fs::write(&file, &b).unwrap();
    let open = Some(Turn::Open { since: 1_800_000_000 });
    assert_eq!(claude.turn(&home, &handed("/wb", other)), open, "shorter on its inode, it is read whole");
    let _ = std::fs::remove_dir_all(&kept);
    let _ = std::fs::remove_dir_all(&theirs);
}

/// A name cut where the file ended at the last look, its rest added since,
/// makes the file the session's: what was added is searched from far
/// enough back to hold the whole name.
#[test]
fn a_brief_named_across_where_the_file_grew_makes_it_read_whole() {
    use std::io::{Seek, SeekFrom, Write};
    let claude = Harness::read("claude-code").unwrap();
    let (kept, theirs) = (scratch("cut"), scratch("cut-theirs"));
    let (home, their_home) = (claude.home(&kept, None, &kept), claude.home(&theirs, None, &theirs));
    let other = "/briefs/b-1-1.md";
    claude.write_session(&home, &run("/wa", "/briefs/a-1-1.md"), true, 1_800_000_000).unwrap();
    claude.write_session(&their_home, &run("/wb", other), true, 1_800_000_000).unwrap();
    let (file, b) = (written(&kept), std::fs::read_to_string(written(&theirs)).unwrap());
    // A line of /wa's as long as /wb's session, then one cut short in /wb's brief, all but ".md".
    let at = std::fs::metadata(&file).unwrap().len();
    let padding = wa_line(b.len(), "") + &wa_line(200, &other[..other.len() - 3]);
    std::fs::OpenOptions::new().append(true).open(&file).unwrap().write_all(padding.as_bytes()).unwrap();
    assert_eq!(claude.turn(&home, &handed("/wb", other)), None, "it names /wa alone");

    // /wb's session written over the first line, which a look at what was added does not reach.
    let mut f = std::fs::OpenOptions::new().write(true).open(&file).unwrap();
    f.seek(SeekFrom::Start(at)).unwrap();
    f.write_all(b.as_bytes()).unwrap();
    f.seek(SeekFrom::End(0)).unwrap();
    f.write_all(format!(".md\"}}\n{}", wa_line(200, "")).as_bytes()).unwrap();
    let open = Some(Turn::Open { since: 1_800_000_000 });
    assert_eq!(claude.turn(&home, &handed("/wb", other)), open, "grown into its brief's name, it is read whole");
    let _ = std::fs::remove_dir_all(&kept);
    let _ = std::fs::remove_dir_all(&theirs);
}

/// A Claude Code session runs in the host user's `~/.claude` whatever its
/// account: its line points it nowhere else. So the home its
/// session files are read under is that one, a bound account's kept
/// directory or not, and a bound login whose file is that home's own is
/// linked nowhere. One kept elsewhere is refused: the session would run on
/// the host user's login, not its account's.
#[test]
fn a_bound_claude_code_session_is_read_where_it_runs_the_host_user_s_own_home() {
    let claude = Harness::read("claude-code").unwrap();
    let user = scratch("claude-bound");
    let kept_on = user.join("kept/claude-code@two");
    let home = claude.home(&user, Some(&kept_on), &user.join("kept/claude-code"));
    assert_eq!(home.path(), user.join(".claude"));
    let start = |logins: &[(String, std::path::PathBuf)]| {
        let start = factorium_harness::Start {
            command: "claude",
            dir: "/start",
            worktree: "/worktree",
            model: None,
            guard: "factorium",
            home: &home,
            user_home: &user,
            logins,
            env: Vec::new(),
            brief: "/briefs/web-1-1.md",
            secrets: None,
        };
        claude.launch(&start)
    };
    let own = [(".credentials.json".to_string(), user.join(".claude/.credentials.json"))];
    let launched = start(&own).unwrap();
    assert!(
        launched.kept.iter().all(|k| !matches!(k, factorium_harness::Kept::Link { .. })),
        "its own login is linked nowhere: {:?}",
        launched.kept
    );
    let elsewhere = [(".credentials.json".to_string(), user.join("other/.credentials.json"))];
    let Err(refused) = start(&elsewhere) else { panic!("a login kept elsewhere is refused") };
    assert!(refused.contains("other/.credentials.json"), "{refused}");
    let _ = std::fs::remove_dir_all(&user);
}

/// One reader answers a Claude Code session's turn, found by its worktree
/// and brief or by its id: a turn its user interrupted ended there, for
/// both, and a named session's lines are its own whatever directory they say.
#[test]
fn a_claude_code_turn_its_user_interrupts_ends_there_found_either_way() {
    let claude = Harness::read("claude-code").unwrap();
    let kept = scratch("interrupted");
    let home = claude.home(&kept, None, &kept);
    let brief = "/briefs/w-1-1.md";
    claude.write_session(&home, &run("/w", brief), true, 1_800_000_000).unwrap();
    claude.chat_stand_in(&home, ("/elsewhere", "chat-1"), Some("look"), None, false, 1_800_000_000).unwrap();
    let stop = serde_json::json!({"type": "user", "cwd": "/w", "isSidechain": false, "interruptedMessageId": "m",
        "timestamp": "2027-01-15T08:00:05Z", "message": {"role": "user", "content": "[Request interrupted by user]"}});
    for file in [written_in(&kept, "factorium-"), written_in(&kept, "chat-1")] {
        let mut text = std::fs::read_to_string(&file).unwrap();
        text.push_str(&format!("{stop}\n"));
        std::fs::write(&file, text).unwrap();
    }
    let closed = Some(Turn::Closed { since: 1_800_000_005, started: Some(1_800_000_000) });
    assert_eq!(claude.turn(&home, &handed("/w", brief)), closed);
    assert_eq!(claude.turn(&home, &Which::Named("chat-1".into())), closed);
    assert_eq!(claude.turn(&home, &Which::Named("chat-2".into())), None, "no file of its id");
    let _ = std::fs::remove_dir_all(&kept);
}

/// The one session file under `root` whose name starts with `name`.
fn written_in(root: &std::path::Path, name: &str) -> std::path::PathBuf {
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for p in std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()) {
            if p.is_dir() {
                dirs.push(p);
            } else if p.file_name().is_some_and(|f| f.to_string_lossy().starts_with(name)) {
                return p;
            }
        }
    }
    panic!("no file {name} under {}", root.display())
}
