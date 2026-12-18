//! Whether a session took a text as a prompt, as each harness's session
//! files say it, or do not.

use std::path::Path;

use factorium_harness::{Handed, Harness, Which};

/// The session started in `/start`, run in `cwd` and handed `brief`.
fn run(cwd: &str, brief: &str) -> Handed {
    Handed::new("/start", cwd, brief)
}

/// Claude Code's, Codex's and agy's session files say what they took: with none,
/// they took nothing. Every other harness's files do not say, so it never
/// answers.
#[test]
fn only_claude_code_codex_and_agy_session_files_say_whether_a_text_was_taken_as_a_prompt() {
    let nowhere = Path::new("/nonexistent/factorium-prompted");
    let handed = Which::Handed(run("/w", "brief"));
    for &h in Harness::all() {
        let home = h.home(nowhere, None, nowhere);
        let said = h.prompted(&home, &handed, "use the v2 API", 0);
        let says = if matches!(h.key(), "claude-code" | "codex" | "agy") { Some(false) } else { None };
        assert_eq!(said, says, "{}", h.key());
    }
}

/// A session named by its id says what it took from its own file: the
/// prompt it took at or after the time asked, and no other; with no file,
/// it does not say.
#[test]
fn a_named_session_s_file_says_whether_it_took_a_text_since_a_time() {
    let claude = Harness::read("claude-code").unwrap();
    let kept = std::env::temp_dir().join(format!("factorium-chat-prompted-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&kept);
    let home = claude.home(&kept, None, &kept);
    let named = Which::Named("chat-1".into());
    assert_eq!(claude.prompted(&home, &named, "hello", 0), None);

    claude.chat_stand_in(&home, ("/w", "chat-1"), Some("hello"), None, false, 1_800_000_000).unwrap();

    assert_eq!(claude.prompted(&home, &named, "hello", 1_800_000_000), Some(true));
    assert_eq!(claude.prompted(&home, &named, "hello", 1_800_000_001), Some(false));
    assert_eq!(claude.prompted(&home, &named, "goodbye", 0), Some(false));
    let _ = std::fs::remove_dir_all(&kept);
}

/// A stand-in session that took a prompt writes it as its harness would:
/// where the harness's files say what it took, they say it took that text
/// at that time, in a turn that ended then; where they do not, the stand-in
/// writes nothing and its harness still does not say.
#[test]
fn a_stand_in_session_that_took_a_prompt_says_so_where_its_harness_s_files_do() {
    let at = 1_800_000_000;
    let handed = Which::Handed(run("/w", "brief"));
    for &h in Harness::all() {
        let kept = std::env::temp_dir().join(format!("factorium-took-{}-{}", h.key(), std::process::id()));
        let _ = std::fs::remove_dir_all(&kept);
        let home = h.home(&kept, None, &kept);
        h.write_session(&home, &run("/w", "brief"), true, at - 60).unwrap();
        let wrote = h.write_took(&home, &run("/w", "brief"), "use the v2 API", at).unwrap();
        assert_eq!(wrote, h.prompted(&home, &handed, "use the v2 API", 0).is_some(), "{}", h.key());
        if wrote {
            assert_eq!(h.prompted(&home, &handed, "use the v2 API", at), Some(true), "{}", h.key());
            assert_eq!(h.prompted(&home, &handed, "use the v2 API", at + 1), Some(false), "{}", h.key());
            assert_eq!(h.prompted(&home, &handed, "something else", 0), Some(false), "{}", h.key());
            let turn = h.turn(&home, &handed);
            assert_eq!(turn, Some(factorium_harness::Turn::Closed { since: at, started: Some(at) }), "{}", h.key());
        }
        let _ = std::fs::remove_dir_all(&kept);
    }
}
