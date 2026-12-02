//! Whether a session took a text as a prompt, as each harness's session
//! files say it, or do not.

use std::path::Path;

use factorium_harness::Harness;

/// Claude Code's session files say what it took: with none, it took
/// nothing. Every other harness's files do not say, so it never answers.
#[test]
fn only_claude_code_s_session_files_say_whether_a_text_was_taken_as_a_prompt() {
    let nowhere = Path::new("/nonexistent/factorium-prompted");
    for &h in Harness::all() {
        let home = h.home(nowhere, None, nowhere);
        let said = h.prompted(&home, "/w", "brief", "use the v2 API", 0);
        let says = if h == Harness::read("claude-code").unwrap() { Some(false) } else { None };
        assert_eq!(said, says, "{}", h.key());
    }
}

/// A chat session's file says what it took, by the session's id: the
/// prompt it took at or after the time asked, and no other; with no file,
/// it does not say.
#[test]
fn a_chat_session_s_file_says_whether_it_took_a_text_since_a_time() {
    let claude = Harness::read("claude-code").unwrap();
    let kept = std::env::temp_dir().join(format!("factorium-chat-prompted-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&kept);
    let home = claude.home(&kept, None, &kept);
    assert_eq!(claude.chat_prompted(&home, "chat-1", "hello", 0), None);

    claude.chat_stand_in(&home, ("/w", "chat-1"), Some("hello"), None, false, 1_800_000_000).unwrap();

    assert_eq!(claude.chat_prompted(&home, "chat-1", "hello", 1_800_000_000), Some(true));
    assert_eq!(claude.chat_prompted(&home, "chat-1", "hello", 1_800_000_001), Some(false));
    assert_eq!(claude.chat_prompted(&home, "chat-1", "goodbye", 0), Some(false));
    let _ = std::fs::remove_dir_all(&kept);
}
