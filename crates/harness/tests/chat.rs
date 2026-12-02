//! A chat session's line and what its file says of a turn.

use factorium_harness::{Chat, Chatted, Harness};

/// The line runs the secrets file first only where one is given, and
/// names its session to resume or to start fresh under, as asked.
#[test]
fn a_chat_line_reads_a_secrets_file_only_where_one_is_given() {
    let claude = Harness::read("claude-code").unwrap();
    let chat = Chat {
        command: "claude",
        model: None,
        dir: "/w",
        path: "/bin",
        secrets: None,
        session: "chat-1",
        resume: false,
    };
    let bare = claude.chat_line(&chat).unwrap();
    assert!(bare.starts_with("cd '/w' && export") && bare.ends_with("--session-id 'chat-1'"), "{bare}");
    assert!(!bare.contains("rm -f"), "no secrets file to read: {bare}");

    let with = claude.chat_line(&Chat { secrets: Some("/s/env"), resume: true, ..chat }).unwrap();
    assert!(with.starts_with(". '/s/env' && rm -f '/s/env' && "), "{with}");
    assert!(with.contains("--resume 'chat-1'"), "{with}");
}

/// A turn its user stops ends there, with what it said before; the lines
/// between that are not its own text (a tool's result) say nothing.
#[test]
fn a_chat_turn_its_user_interrupts_ends_with_what_it_said_so_far() {
    let claude = Harness::read("claude-code").unwrap();
    let kept = std::env::temp_dir().join(format!("factorium-chat-interrupted-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&kept);
    let home = claude.home(&kept, None, &kept);
    let at = 1_800_000_000;
    claude.chat_stand_in(&home, ("/w", "chat-1"), Some("look"), Some("looking"), false, at).unwrap();
    let file =
        std::fs::read_dir(home.path().join("projects")).unwrap().next().unwrap().unwrap().path().join("chat-1.jsonl");
    let rest = [
        serde_json::json!({ "type": "user", "message": { "role": "user", "content": [{ "type": "tool_result", "content": "ok" }] } }),
        serde_json::json!({ "type": "user", "interruptedMessageId": "msg_1", "message": { "role": "user", "content": "stopped" } }),
        serde_json::json!({ "type": "assistant", "message": { "role": "assistant", "stop_reason": "end_turn", "content": [{ "type": "text", "text": "after" }] } }),
    ];
    let mut text = std::fs::read_to_string(&file).unwrap();
    text.extend(rest.iter().map(|l| format!("{l}\n")));
    std::fs::write(&file, text).unwrap();

    let said = claude.chatted(&home, "chat-1", "look", at).unwrap();
    assert_eq!(said, Chatted { text: "looking".into(), tokens_in: 1000, tokens_out: 50, ended: true });
    let _ = std::fs::remove_dir_all(&kept);
}
