//! The owner chat (docs/adr/0042): the owner's Feishu messages that quote no card, while
//! `owner_chat_dir` is set, taken at once with a reaction and typed into an interactive
//! Claude Code session in that directory, in a backend terminal he can watch and type in; its
//! answer, read from the session's file, is replied. A chat's turns go on in one session until
//! he says `/new`, a terminal closed is opened again on it, messages sent while a turn runs are
//! its next turn's, a turn he types in the tab is his, a turn past `owner_chat_bound` is
//! interrupted, and one that fails is told him and is a finding.

use std::path::PathBuf;

use factorium::host::Host;
use factorium_harness::{Harness, Home};
use serde_json::{Value, json};

use crate::fixture::{ESCAPE, OWNER, Terminal, World, bounded, paused, program};

const MESSAGES: &str = "im.message.receive_v1";
const ON: Harness = Harness::ClaudeCode;

/// A world whose owner is set, whose kit's Claude Code is a stand-in program, and whose owner
/// chat runs in a directory of its own; the listeners ready. Answers it and the dir.
pub(crate) async fn chatting() -> (World, PathBuf) {
    let w = World::tokyo();
    let claude = w.dir.join("claude");
    program(&claude, "#!/bin/sh\n");
    w.kit_of(&[format!("claude-code={}", claude.display())]).await;
    let dir = w.dir.join("control");
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    w.owner_set().await;
    w.app.settings_set_given(Some("owner_chat_dir"), Some(&dir.to_string_lossy())).await.unwrap();
    w.tick().await;
    let t = w.tick().await;
    assert!(t.heard.iter().any(|h| h["ready"] == true), "{:?}", t.heard);
    (w, dir)
}

/// The owner's message `id`, fed to the listener.
fn say(w: &World, id: &str, text: &str, at: i64) {
    say_quoting(w, id, text, at, None)
}

/// The owner's message `id`, quoting message `quoted` if any, fed to the listener.
pub(crate) fn say_quoting(w: &World, id: &str, text: &str, at: i64, quoted: Option<&str>) {
    let mut m = json!({
        "type": MESSAGES, "message_id": id, "sender_id": OWNER, "sender_type": "user",
        "chat_id": "oc_owner", "chat_type": "p2p", "message_type": "text", "content": text,
        "create_time": at.to_string(),
    });
    if let Some(q) = quoted {
        (m["parent_id"], m["root_id"]) = (json!(q), json!(q));
    }
    assert!(w.host.programs.lark.lock().unwrap().listeners.lock().unwrap().feed(MESSAGES, &m.to_string()));
}

pub(crate) fn replies(w: &World) -> Vec<(String, String)> {
    w.host.programs.lark.lock().unwrap().replies.clone()
}

fn reactions(w: &World) -> Vec<(String, String)> {
    w.host.programs.lark.lock().unwrap().reactions.clone()
}

/// Doctor's view of the chat: its session and terminal, among the rest.
pub(crate) async fn chat(w: &World) -> Value {
    w.doctor().await["owner_chat"]["chats"]["oc_owner"].clone()
}

/// The chat terminals the backend opened, by handle.
fn terminals(w: &World) -> Vec<(String, Terminal)> {
    w.host
        .programs
        .backend
        .terminals
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, t)| t.title.starts_with("飞书"))
        .map(|(h, t)| (h.clone(), t.clone()))
        .collect()
}

pub(crate) fn terminal(w: &World, handle: &str) -> Terminal {
    w.host.programs.backend.terminals.lock().unwrap()[handle].clone()
}

/// Where Claude Code keeps the owner's sessions: his own home's.
fn home(w: &World) -> Home {
    ON.home(&w.host.home(), None, &w.data().kept(ON.key()))
}

/// The chat's session, as its agent: writes to its file the prompt `said`, if any, and its
/// `answer`, if any, its turn ended if `ended`.
async fn writes(w: &World, dir: &std::path::Path, said: Option<&str>, answer: Option<&str>, ended: bool) {
    let id = chat(w).await["session"].as_str().unwrap().to_string();
    let at = (w.app_now() / 1000) as u64;
    ON.chat_stand_in(&home(w), (&dir.to_string_lossy(), &id), said, answer, ended, at).unwrap();
}

/// The chat's agent takes the last line typed at its terminal and answers `answer`.
pub(crate) async fn answers(w: &World, dir: &std::path::Path, answer: &str) {
    let handle = chat(w).await["terminal"].as_str().unwrap().to_string();
    let typed = terminal(w, &handle).sent.last().cloned().expect("a prompt typed");
    writes(w, dir, Some(&typed), Some(answer), true).await;
}

/// The value after `flag` in the shell line `line`, unquoted.
fn after(line: &str, flag: &str) -> Option<String> {
    let rest = line.split(&format!(" {flag} ")).nth(1)?;
    Some(rest.split_whitespace().next()?.trim_matches('\'').to_string())
}

#[tokio::test]
async fn an_unquoted_message_is_typed_into_a_session_in_a_backend_terminal_and_its_answer_replied() {
    let (w, dir) = chatting().await;
    say(&w, "om_m1", "我随便给你发个消息哦，你看看", 1_000);
    let t = w.tick().await;
    assert!(t.heard.iter().any(|h| h["message"] == "om_m1" && h["kept"] == true), "{:?}", t.heard);
    assert_eq!(reactions(&w), vec![("om_m1".to_string(), "OnIt".to_string())]);

    // One terminal, in the directory, titled for the owner to find; Claude Code in it as his
    // own sessions there run (every setting source, no permission prompts), interactive, on a
    // session named from its start; the message typed at it.
    let opened = terminals(&w);
    assert_eq!(opened.len(), 1, "{opened:?}");
    let (handle, term) = &opened[0];
    assert_eq!((term.worktree.as_path(), term.title.as_str()), (dir.as_path(), "飞书 · control"));
    let c = chat(&w).await;
    assert_eq!(
        (c["terminal"].as_str(), after(&term.line, "--session-id").as_deref()),
        (Some(handle.as_str()), c["session"].as_str())
    );
    assert!(term.line.contains("--dangerously-skip-permissions"), "{}", term.line);
    for headless in [" -p ", "stream-json", "--setting-sources", "--resume"] {
        assert!(!term.line.contains(headless), "{headless}: {}", term.line);
    }
    assert_eq!(term.sent, vec!["我随便给你发个消息哦，你看看".to_string()]);
    assert!(replies(&w).is_empty(), "no answer before the session gives one");

    answers(&w, &dir, "好的，我看了。").await;
    w.tick().await;
    assert_eq!(replies(&w), vec![("om_m1".to_string(), "好的，我看了。".to_string())]);
    let sent = w.host.ran.lock().unwrap().iter().filter(|r| r.contains("+messages-reply")).cloned().collect::<Vec<_>>();
    assert!(sent.len() == 1 && sent[0].contains(" --markdown "), "as markdown: {sent:?}");

    // What the turn took, read from the session's file, is doctor's to read; nothing fails.
    let d = w.doctor().await;
    assert_eq!(
        d["owner_chat"]["last_day"],
        json!({ "turns": 1, "ms": d["owner_chat"]["last_day"]["ms"], "tokens_in": 15, "tokens_out": 11 })
    );
    assert!(w.finding("owner_chat").await.is_none());
}

#[tokio::test]
async fn the_next_message_is_typed_into_the_same_terminal_and_one_closed_is_opened_again_on_its_session() {
    let (w, dir) = chatting().await;
    say(&w, "om_m1", "first", 1_000);
    w.tick().await;
    answers(&w, &dir, "一").await;
    w.tick().await;
    let (handle, id) = {
        let c = chat(&w).await;
        (c["terminal"].as_str().unwrap().to_string(), c["session"].as_str().unwrap().to_string())
    };

    say(&w, "om_m2", "second", 2_000);
    w.tick().await;
    assert_eq!(terminals(&w).len(), 1, "no second terminal");
    assert_eq!(terminal(&w, &handle).sent, ["first", "second"]);
    answers(&w, &dir, "二").await;
    w.tick().await;
    assert_eq!(replies(&w)[1], ("om_m2".to_string(), "二".to_string()));

    // He closes the tab: the next message opens it again, resumed on the same session.
    w.host.programs.backend.terminals.lock().unwrap().get_mut(&handle).unwrap().alive = false;
    say(&w, "om_m3", "third", 3_000);
    w.tick().await;
    let c = chat(&w).await;
    let again = c["terminal"].as_str().unwrap().to_string();
    assert_ne!(again, handle);
    let line = terminal(&w, &again).line;
    assert_eq!((after(&line, "--resume"), c["session"].as_str()), (Some(id.clone()), Some(id.as_str())), "{line}");
    assert_eq!(terminal(&w, &again).sent, ["third"]);
    answers(&w, &dir, "三").await;
    w.tick().await;
    assert_eq!(replies(&w)[2], ("om_m3".to_string(), "三".to_string()));
}

#[tokio::test]
async fn the_owner_says_new_and_a_fresh_session_opens_in_the_terminal_s_place() {
    let (w, dir) = chatting().await;
    say(&w, "om_m1", "first", 1_000);
    w.tick().await;
    answers(&w, &dir, "一").await;
    w.tick().await;
    let (handle, id) = {
        let c = chat(&w).await;
        (c["terminal"].as_str().unwrap().to_string(), c["session"].as_str().unwrap().to_string())
    };

    // 「/new」 is answered at once that a fresh one starts; its terminal is closed.
    say(&w, "om_m2", "/new", 2_000);
    w.tick().await;
    assert_eq!(replies(&w)[1], ("om_m2".to_string(), "好，开始新会话。".to_string()));
    assert!(terminal(&w, &handle).closed);
    assert_eq!(terminal(&w, &handle).sent, ["first"], "no turn for /new alone");

    say(&w, "om_m3", "third", 3_000);
    w.tick().await;
    let c = chat(&w).await;
    let line = terminal(&w, c["terminal"].as_str().unwrap()).line;
    let fresh = after(&line, "--session-id").expect("a fresh session");
    assert!(fresh != id && c["session"] == fresh.as_str() && !line.contains("--resume"), "{line}");
    answers(&w, &dir, "新的会话。").await;
    w.tick().await;
    assert_eq!(replies(&w)[2], ("om_m3".to_string(), "新的会话。".to_string()));
}

#[tokio::test]
async fn messages_sent_while_a_turn_runs_are_given_together_to_the_next_turn() {
    let (w, dir) = chatting().await;
    say(&w, "om_m1", "first", 1_000);
    w.tick().await;
    say(&w, "om_m2", "second", 61_000);
    say(&w, "om_m3", "third", 121_000);
    w.tick().await;
    // Each taken at once, none typed while a turn runs.
    assert_eq!(reactions(&w).len(), 3);
    let handle = chat(&w).await["terminal"].as_str().unwrap().to_string();
    assert_eq!(terminal(&w, &handle).sent.len(), 1);
    answers(&w, &dir, "一").await;
    w.tick().await;

    let sent = terminal(&w, &handle).sent;
    let typed = sent.last().unwrap();
    assert_eq!(sent.len(), 2, "one turn for both: {sent:?}");
    let (second, third) = (typed.find("second").unwrap(), typed.find("third").unwrap());
    assert!(second < third, "in order: {typed}");
    assert!(
        typed.contains("09:01 +09:00] second") && typed.contains("09:02 +09:00] third"),
        "each with its time: {typed}"
    );
    // The second turn's answer goes to the last message it was given.
    answers(&w, &dir, "二").await;
    w.tick().await;
    assert_eq!(replies(&w).iter().map(|r| r.0.as_str()).collect::<Vec<_>>(), ["om_m1", "om_m3"]);
}

#[tokio::test]
async fn a_turn_the_owner_types_in_the_tab_is_his_and_a_feishu_message_waits_for_its_end() {
    let (w, dir) = chatting().await;
    say(&w, "om_m1", "first", 1_000);
    w.tick().await;
    answers(&w, &dir, "一").await;
    w.tick().await;
    let handle = chat(&w).await["terminal"].as_str().unwrap().to_string();

    // He types in the tab; while his turn runs, a Feishu message is taken and waits.
    writes(&w, &dir, Some("我自己问一句"), None, false).await;
    say(&w, "om_m2", "second", 2_000);
    w.tick().await;
    assert_eq!(reactions(&w).len(), 2);
    assert_eq!(terminal(&w, &handle).sent, ["first"], "not typed during his turn");

    // His turn ends: nothing of it goes to Feishu, and the waiting message is typed.
    writes(&w, &dir, None, Some("这是给他本人的回答"), true).await;
    w.tick().await;
    assert_eq!(terminal(&w, &handle).sent, ["first", "second"]);
    assert_eq!(replies(&w).len(), 1, "{:?}", replies(&w));
    answers(&w, &dir, "二").await;
    w.tick().await;
    assert_eq!(replies(&w)[1], ("om_m2".to_string(), "二".to_string()));
}

#[tokio::test]
async fn a_turn_past_its_bound_is_interrupted_and_one_that_fails_is_told_and_is_a_finding() {
    let (w, dir) = chatting().await;
    w.app.settings_set(Some("owner_chat_bound"), Some(60)).await.unwrap();
    say(&w, "om_m1", "看看现在怎样", 1_000);
    w.tick().await;
    let handle = chat(&w).await["terminal"].as_str().unwrap().to_string();
    let typed = terminal(&w, &handle).sent.last().cloned().unwrap();
    writes(&w, &dir, Some(&typed), Some("我先看看 doctor"), false).await;
    w.advance(2);
    w.tick().await;
    let (_, told) = &replies(&w)[0];
    assert!(told.contains("这一轮超过 1 分钟，已停下"), "{told}");
    assert!(told.contains("我先看看 doctor"), "what it had said: {told}");
    // Interrupted with Escape, its terminal left open; no finding.
    let term = terminal(&w, &handle);
    assert!(term.sent.last().is_some_and(|k| k == ESCAPE) && term.alive && !term.closed, "{term:?}");
    assert!(w.finding("owner_chat").await.is_none(), "a turn ended at its bound is no finding");

    // A terminal the backend will not open fails the turn: told him, and a finding.
    term_closed(&w, &handle);
    *w.host.programs.backend.refuse_open.lock().unwrap() = true;
    say(&w, "om_m2", "再试一次", 2_000);
    w.tick().await;
    let (to, told) = &replies(&w)[1];
    assert_eq!(to, "om_m2");
    assert!(told.contains("出错"), "{told}");
    assert!(w.finding("owner_chat").await.is_some());

    // The next turn that goes well clears it.
    *w.host.programs.backend.refuse_open.lock().unwrap() = false;
    say(&w, "om_m3", "好了吗", 3_000);
    w.tick().await;
    answers(&w, &dir, "好了").await;
    w.tick().await;
    assert_eq!(replies(&w)[2], ("om_m3".to_string(), "好了".to_string()));
    assert!(w.finding("owner_chat").await.is_none());
}

/// He closes terminal `handle`.
fn term_closed(w: &World, handle: &str) {
    let mut t = w.host.programs.backend.terminals.lock().unwrap();
    let term = t.get_mut(handle).unwrap();
    (term.alive, term.closed) = (false, true);
}

#[tokio::test]
async fn with_no_owner_chat_dir_an_unquoted_message_gets_the_bot_s_reply_and_no_turn() {
    let (w, _) = chatting().await;
    w.app.settings_set_given(Some("owner_chat_dir"), Some("")).await.unwrap();
    say(&w, "om_m1", "在吗", 1_000);
    w.tick().await;
    assert_eq!(replies(&w), vec![("om_m1".to_string(), "引用一张卡片回复，我才知道是哪件事".to_string())]);
    assert!(reactions(&w).is_empty());
    assert!(terminals(&w).is_empty());
    assert_eq!(w.doctor().await["owner_chat"]["off"].as_str().map(|s| s.contains("unset")), Some(true));
}

#[tokio::test]
async fn a_long_reply_is_sent_in_parts_each_within_what_a_feishu_post_holds() {
    let (w, dir) = chatting().await;
    let (first, second) = ("a".repeat(15_000), "b".repeat(10_000));
    say(&w, "om_m1", "写长一点", 1_000);
    w.tick().await;
    answers(&w, &dir, &format!("{first}\n{second}")).await;
    w.tick().await;
    assert_eq!(replies(&w), vec![("om_m1".to_string(), first), ("om_m1".to_string(), second)]);
}

#[tokio::test]
async fn a_reply_line_longer_than_a_post_is_cut_between_characters() {
    let (w, dir) = chatting().await;
    let line = "长".repeat(7_000);
    say(&w, "om_m1", "一行写长", 1_000);
    w.tick().await;
    answers(&w, &dir, &line).await;
    w.tick().await;
    let (head, tail) = ("长".repeat(6_666), "长".repeat(334));
    assert_eq!(replies(&w), vec![("om_m1".to_string(), head), ("om_m1".to_string(), tail)]);
}

#[tokio::test]
async fn a_terminal_closed_while_its_turn_runs_fails_the_turn_and_the_next_message_opens_one_again() {
    let (w, dir) = chatting().await;
    say(&w, "om_m1", "看看", 1_000);
    w.tick().await;
    let handle = chat(&w).await["terminal"].as_str().unwrap().to_string();
    term_closed(&w, &handle);
    w.tick().await;
    let (to, told) = &replies(&w)[0];
    assert_eq!(to, "om_m1");
    assert!(told.contains("its terminal was closed while the turn ran; say it again"), "{told}");
    let c = chat(&w).await;
    assert!(c["terminal"].is_null() && c["session"].is_string(), "the terminal is gone, the session kept: {c}");

    say(&w, "om_m2", "再看看", 2_000);
    w.tick().await;
    let again = chat(&w).await["terminal"].as_str().unwrap().to_string();
    assert_ne!(again, handle);
    answers(&w, &dir, "好").await;
    w.tick().await;
    assert_eq!(replies(&w)[1], ("om_m2".to_string(), "好".to_string()));
}

#[tokio::test]
async fn a_message_kept_whose_reaction_feishu_refuses_is_typed_all_the_same() {
    let (w, _) = chatting().await;
    w.host.programs.fault("react-refused", true);
    say(&w, "om_m1", "在吗", 1_000);
    let t = w.tick().await;
    let heard = t.heard.iter().find(|h| h["message"] == "om_m1").expect("the message heard");
    assert!(heard["kept"] == true, "{heard}");
    assert!(t.notices.iter().any(|n| n["failed"] == "react:om_m1"), "{:?}", t.notices);
    assert!(reactions(&w).is_empty());
    let handle = chat(&w).await["terminal"].as_str().unwrap().to_string();
    assert_eq!(terminal(&w, &handle).sent, vec!["在吗".to_string()]);
}

#[tokio::test]
async fn a_message_kept_whose_reaction_feishu_holds_starts_its_turn_and_is_reacted_once_it_answers() {
    let (w, _) = chatting().await;
    let (hold, starts, end) = paused();
    w.host.programs.lark.lock().unwrap().during = Some(hold);
    say(&w, "om_m1", "在吗", 1_000);
    let t = bounded("a tick while Feishu holds the reaction", w.tick_alone()).await;
    assert!(t.heard.iter().any(|h| h["message"] == "om_m1" && h["kept"] == true), "{:?}", t.heard);
    assert!(chat(&w).await["running_since"].is_number(), "its turn started in the tick");
    bounded("the reaction beside the ticks", starts).await.unwrap();
    let t = bounded("the next tick while Feishu holds it", w.tick_alone()).await;
    assert!(!t.notices.iter().any(|n| n["sent"].is_string()), "{:?}", t.notices);

    end.send(()).unwrap();
    bounded("the reaction's end", w.app.held_ended()).await;
    let t = w.tick().await;
    assert!(t.notices.iter().any(|n| n["sent"] == "react:om_m1"), "{:?}", t.notices);
    w.tick().await;
    assert_eq!(reactions(&w), vec![("om_m1".to_string(), "OnIt".to_string())], "made once");
    let ran = w.host.ran.lock().unwrap().iter().filter(|r| r.starts_with("lark-cli im reactions create")).count();
    assert_eq!(ran, 1, "asked once");
}

#[tokio::test]
async fn a_turn_s_reply_feishu_refuses_once_is_sent_the_next_tick_once() {
    let (w, dir) = chatting().await;
    say(&w, "om_m1", "看看现在怎样", 1_000);
    w.tick().await;
    w.host.programs.fault("reply-refused", true);
    answers(&w, &dir, "都好").await;
    let t = w.tick().await;
    let ended = t.heard.iter().find(|c| c["turn"] == "om_m1").expect("the turn ended");
    assert!(ended["failed"].is_null(), "the turn itself went well: {ended}");
    assert!(t.notices.iter().any(|h| h["failed"] == "chat:om_m1/0"), "{:?}", t.notices);
    assert!(replies(&w).is_empty());
    assert!(w.finding("owner_chat").await.is_none(), "the turn is no finding");

    w.host.programs.fault("reply-refused", false);
    let t = w.tick().await;
    assert!(t.notices.iter().any(|h| h["sent"] == "chat:om_m1/0"), "{:?}", t.notices);
    w.tick().await;
    assert_eq!(replies(&w), vec![("om_m1".to_string(), "都好".to_string())], "sent once");
    assert!(w.doctor().await["notices"]["failing"].as_object().unwrap().is_empty());
}

#[tokio::test]
async fn a_turn_s_reply_that_fails_is_tried_each_tick_and_past_its_bound_is_a_finding() {
    let (w, dir) = chatting().await;
    say(&w, "om_m1", "看看现在怎样", 1_000);
    w.tick().await;
    w.host.programs.fault("reply-refused", true);
    answers(&w, &dir, "都好").await;
    crate::notices::fails_then_found(&w, "notice:chat:om_m1/0").await;
    w.host.programs.fault("reply-refused", false);
    w.tick().await;
    assert_eq!(replies(&w), vec![("om_m1".to_string(), "都好".to_string())]);
    assert!(w.findings().await.iter().all(|f| f["key"] != "notice:chat:om_m1/0"), "sent: cleared");
}

#[tokio::test]
async fn an_owner_chat_dir_that_is_no_directory_fails_the_turn_and_opens_no_terminal() {
    let (w, dir) = chatting().await;
    std::fs::remove_dir(&dir).unwrap();
    say(&w, "om_m1", "在吗", 1_000);
    w.tick().await;
    let (to, told) = &replies(&w)[0];
    assert_eq!(to, "om_m1");
    assert!(told.contains("is no directory"), "{told}");
    assert!(terminals(&w).is_empty());
    assert!(w.finding("owner_chat").await.is_some());
}
