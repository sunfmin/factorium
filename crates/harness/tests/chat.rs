//! A chat session's line and what its file says of a turn.

use factorium_harness::{Chat, Given, Harness, SessionTurn};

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

    assert_eq!(chatted(&home, "look", at), ("looking".into(), 15, 11, true));
    let _ = std::fs::remove_dir_all(&kept);
}

/// What the turn the owner chat gave `said` at or after `at` in says: its
/// text, its tokens, and whether it ended.
fn chatted(home: &factorium_harness::Home, said: &str, at: u64) -> (String, u64, u64, bool) {
    let claude = Harness::read("claude-code").unwrap();
    let t: SessionTurn = claude.chat_given(home, "chat-1", Given { text: said, since: at }).unwrap();
    (t.text, t.tokens_in, t.tokens_out, t.ended.is_some())
}

/// The session file of a stand-in chat session that took `said` at `at`
/// and then wrote `rest`, under `kept`.
fn chat_with(kept: &std::path::Path, at: u64, rest: &[serde_json::Value]) -> factorium_harness::Home {
    let claude = Harness::read("claude-code").unwrap();
    let _ = std::fs::remove_dir_all(kept);
    let home = claude.home(kept, None, kept);
    claude.chat_stand_in(&home, ("/w", "chat-1"), Some("how is it"), None, false, at).unwrap();
    let file =
        std::fs::read_dir(home.path().join("projects")).unwrap().next().unwrap().unwrap().path().join("chat-1.jsonl");
    let mut text = std::fs::read_to_string(&file).unwrap();
    text.extend(rest.iter().map(|l| format!("{l}\n")));
    std::fs::write(&file, text).unwrap();
    home
}

/// One assistant line of message `id`: its `stop` reason, one block, its usage.
fn said(id: &str, stop: &str, block: serde_json::Value, tokens: (u64, u64)) -> serde_json::Value {
    let usage = serde_json::json!({ "input_tokens": tokens.0, "output_tokens": tokens.1 });
    serde_json::json!({ "type": "assistant", "message": { "id": id, "role": "assistant", "stop_reason": stop, "usage": usage, "content": [block] } })
}

/// A turn's reply is its final message's text, read past the message's
/// first line (a thinking block), and not the text of the messages before
/// it; its tokens are the whole turn's.
#[test]
fn a_chat_turn_replies_its_final_message_text_past_a_thinking_line() {
    let kept = std::env::temp_dir().join(format!("factorium-chat-final-{}", std::process::id()));
    let at = 1_800_000_000;
    let think = serde_json::json!({ "type": "thinking", "thinking": "hm" });
    let text = |t: &str| serde_json::json!({ "type": "text", "text": t });
    let tool = serde_json::json!({ "type": "tool_use", "id": "t1", "name": "Bash", "input": {} });
    let interim = [
        said("m1", "tool_use", text("still 13, looking"), (1, 2)),
        said("m1", "tool_use", tool, (1, 2)),
        serde_json::json!({ "type": "user", "message": { "role": "user", "content": [{ "type": "tool_result", "content": "ok" }] } }),
    ];
    let thinking = said("m2", "end_turn", think, (4, 8));
    let final_text = said("m2", "end_turn", text("all done"), (4, 8));

    let mut rest = interim.to_vec();
    rest.extend([thinking.clone(), final_text]);
    let home = chat_with(&kept, at, &rest);
    assert_eq!(chatted(&home, "how is it", at), ("all done".into(), 5, 10, true));

    // Read between its two lines, the final message has no text yet: the
    // turn has not ended, and says what it said so far.
    let mut rest = interim.to_vec();
    rest.push(thinking.clone());
    let home = chat_with(&kept, at, &rest);
    assert_eq!(chatted(&home, "how is it", at), ("still 13, looking".into(), 5, 10, false));

    // A final message with no text ends once a line after it follows.
    let mut rest = interim.to_vec();
    rest.extend([thinking, serde_json::json!({ "type": "user", "message": { "role": "user", "content": "next" } })]);
    let home = chat_with(&kept, at, &rest);
    assert_eq!(chatted(&home, "how is it", at), (String::new(), 5, 10, true));
    let _ = std::fs::remove_dir_all(&kept);
}

/// A prompt given at a time in milliseconds is taken by a line from a
/// second before it on, in the seconds a session writes; never before 0.
#[test]
fn a_prompt_given_in_milliseconds_is_taken_from_the_second_before() {
    assert_eq!(Given::at_ms("look", 1_800_000_000_500).since, 1_799_999_999);
    assert_eq!(Given::at_ms("look", 1_800_000_001_000).since, 1_800_000_000);
    assert_eq!(Given::at_ms("look", 400).since, 0);
}
