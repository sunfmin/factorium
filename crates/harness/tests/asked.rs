//! What a session asked headless answered, as each harness prints it.

use std::path::Path;

use factorium_harness::{Ask, Asked, Harness};

/// What `agy --output-format json` printed on this host (agy 1.5.14), asked
/// "What is 2+3?" with its prompt on stdin.
const AGY_ANSWERED: &str = r#"{"conversation_id":"589a4476-c4ba-43cf-aa44-051d0d1edb9b","status":"SUCCESS","response":"5\n","duration_seconds":3.352896,"num_turns":1,"usage":{"input_tokens":2049,"output_tokens":27,"thinking_tokens":25,"cache_read_tokens":7841,"total_tokens":2076}}"#;
/// And given an empty prompt.
const AGY_FAILED: &str = r#"{"conversation_id":"","status":"ERROR","response":"","error":"Error: empty prompt. Usage: agy --print \"your prompt here\"","duration_seconds":0.000031375,"num_turns":0,"usage":{"input_tokens":0,"output_tokens":0,"thinking_tokens":0,"cache_read_tokens":0,"total_tokens":0},"finished_reason":"error"}"#;

/// agy's answer is its `response`, its session the conversation, its tokens
/// in its input and cache reads; it names no model, so the kit's is it.
#[test]
fn agy_s_real_answer_reads_as_its_conversation_text_and_tokens_cached_ones_among_them() {
    let agy = Harness::read("agy").unwrap();
    assert!(agy.asks());
    let asked = agy.asked(AGY_ANSWERED, Some("gemini-4-neon-high")).unwrap();
    let expected = Asked {
        session: "589a4476-c4ba-43cf-aa44-051d0d1edb9b".into(),
        model: "gemini-4-neon-high".into(),
        text: "5\n".into(),
        tokens_in: 2049 + 7841,
        tokens_out: 27,
    };
    assert_eq!(asked, expected);
    assert_eq!(agy.asked(AGY_ANSWERED, None).unwrap().model, "default");
}

/// A failed run, an empty answer, or no JSON is why it did not answer.
#[test]
fn agy_failing_or_answering_nothing_is_an_error() {
    let agy = Harness::read("agy").unwrap();
    let failed = agy.asked(AGY_FAILED, None).unwrap_err();
    assert!(failed.contains("empty prompt"), "{failed}");
    let blank = AGY_ANSWERED.replace(r#""response":"5\n""#, r#""response":"  ""#);
    assert!(agy.asked(&blank, None).unwrap_err().contains("answered nothing"));
    assert!(agy.asked("", None).unwrap_err().contains("no JSON"));
}

/// What each harness's stand-in prints reads back as what it was to answer.
#[test]
fn each_asking_harness_s_stand_in_reads_back_as_its_answer() {
    let asking: Vec<Harness> = Harness::all().iter().copied().filter(|h| h.asks()).collect();
    assert!(asking.contains(&Harness::Agy), "{asking:?}");
    for harness in asking {
        let answer = Asked { session: "t-1".into(), model: "m".into(), text: "ok".into(), tokens_in: 9, tokens_out: 4 };
        let printed = harness.asked_stand_in(&answer).unwrap();
        assert_eq!(harness.asked(&printed, Some("m")).unwrap(), answer, "{}", harness.key());
    }
}

/// agy is asked on stdin, no `-p` (it would take the next word as the
/// prompt), as the agent with no tools, with HOME its fresh user directory.
#[test]
fn agy_is_asked_on_stdin_as_its_toolless_agent_in_its_own_home() {
    let ask = Ask {
        command: "agy",
        model: Some("gemini-4-neon-high"),
        home: Path::new("/Users/u"),
        path: "/usr/bin",
        user_dir: Path::new("/tmp/pick/home"),
        question: "/tmp/pick/question.md",
        answer: "/tmp/pick/answer.json",
        secrets: None,
        again: None,
    };
    let line = Harness::Agy.ask_line(&ask).unwrap();
    assert!(line.starts_with("exec env -i HOME='/Users/u' PATH='/usr/bin' HOME='/tmp/pick/home' sh -c "), "{line}");
    for part in ["--output-format json", "--disable-slash-commands", "--agent factorium-ask", "command(*)", "--model"] {
        assert!(line.contains(part), "{part}: {line}");
    }
    let (_, redirected) = line.split_once(" < ").unwrap();
    assert!(redirected.contains("/tmp/pick/question.md") && redirected.contains("/tmp/pick/answer.json"), "{line}");
    assert!(!line.contains(" -p "), "{line}");
}

/// A session asked once more is named by its harness's flag for it; Codex
/// asks an ephemeral session, none kept to ask again.
#[test]
fn a_session_is_asked_once_more_by_its_harness_s_flag_and_codex_s_not_at_all() {
    let mut ask = Ask {
        command: "x",
        model: None,
        home: Path::new("/Users/u"),
        path: "/usr/bin",
        user_dir: Path::new("/tmp/pick/home"),
        question: "/tmp/pick/question.md",
        answer: "/tmp/pick/answer.json",
        secrets: None,
        again: None,
    };
    let fresh = Harness::Grok.ask_line(&ask).unwrap();
    assert!(!fresh.contains("--resume"), "{fresh}");
    ask.again = Some("s-1");
    for (harness, flag) in
        [(Harness::ClaudeCode, "--resume"), (Harness::Grok, "--resume"), (Harness::Agy, "--conversation")]
    {
        assert!(harness.asks_again(), "{}", harness.key());
        let line = harness.ask_line(&ask).unwrap();
        assert!(line.contains(&format!("{flag} '\\''s-1'\\''")) || line.contains(&format!("{flag} s-1")), "{line}");
    }
    assert!(!Harness::Codex.asks_again());
    assert_eq!(Harness::Codex.ask_line(&ask), None);
}

/// With no account's login, a fresh user directory links the host user's
/// own, from where its home holds it to where the harness reads it; an
/// account's login, given, is linked there in its place.
#[test]
fn a_fresh_user_directory_links_the_host_user_s_login_when_no_account_s_is_given() {
    let root = std::env::temp_dir().join(format!("factorium-harness-ask-home-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (user_home, fresh, theirs) = (root.join("home"), root.join("fresh"), root.join("fresh-theirs"));
    std::fs::create_dir_all(user_home.join(".grok")).unwrap();
    std::fs::write(user_home.join(".grok/auth.json"), "{}").unwrap();
    std::fs::create_dir_all(&fresh).unwrap();
    Harness::Grok.ask_home(&user_home, &[], &fresh).unwrap();
    assert_eq!(std::fs::read_link(fresh.join("auth.json")).unwrap(), user_home.join(".grok/auth.json"));

    let account = root.join("account-auth.json");
    std::fs::write(&account, "{}").unwrap();
    std::fs::create_dir_all(&theirs).unwrap();
    Harness::Grok.ask_home(&user_home, &[("auth.json".into(), account.clone())], &theirs).unwrap();
    assert_eq!(std::fs::read_link(theirs.join("auth.json")).unwrap(), account);
    let _ = std::fs::remove_dir_all(&root);
}
