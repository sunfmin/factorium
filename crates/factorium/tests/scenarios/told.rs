//! What the sessions run in `owner_chat_dir` say to the owner (docs/adr/0045), told him on
//! Feishu: the tick reads what their files (stand-ins, written here as Claude Code writes them)
//! gained, and sends a turn's final message once it ended, and each question asked at once,
//! each once, through the stand-in `lark-cli`, split as the owner chat's replies are. A turn
//! the owner chat typed is replied instead; one interrupted says nothing; nothing written
//! before the tick first reads the files is sent. What fails is a finding past
//! `notice_bound`, and the owner's reply quoting one goes to the owner chat with the quoted
//! text first.

use std::io::Write;
use std::path::{Path, PathBuf};

use factorium::host::Host;
use factorium_domain::when;
use factorium_harness::{Harness, Home};
use serde_json::{Value, json};

use crate::fixture::{OWNER, World};
use crate::owner_chat::{answers, chat, chatting, replies, say_quoting as say, terminal};

const ON: Harness = Harness::ClaudeCode;

/// Each card delivered, oldest first, as its message_id and its JSON.
fn cards(w: &World) -> Vec<(String, String)> {
    let shown = w.host.lark.lock().unwrap().shown.clone();
    shown.into_iter().map(|(id, c)| (id, c.to_string())).collect()
}

fn home(w: &World) -> Home {
    ON.home(&w.host.home(), None, &w.data().kept(ON.key()))
}

/// The file of session `session` run in `dir`, made empty if it is not there.
fn file(w: &World, dir: &Path, session: &str) -> PathBuf {
    ON.chat_stand_in(&home(w), (&dir.to_string_lossy(), session), None, None, false, 0).unwrap();
    let files = ON.session_files(&home(w), &dir.to_string_lossy());
    files.into_iter().find(|f| f.file_stem().is_some_and(|s| s == session)).expect("its file")
}

/// Session `session` run in `dir` writes `lines`, now.
fn writes(w: &World, dir: &Path, session: &str, lines: &[Value]) {
    let mut f = std::fs::File::options().append(true).open(file(w, dir, session)).unwrap();
    for l in lines {
        let mut l = l.clone();
        (l["timestamp"], l["isSidechain"]) = (json!(when::utc(w.app_now())), json!(false));
        writeln!(f, "{l}").unwrap();
    }
}

fn prompt(text: &str) -> Value {
    json!({ "type": "user", "message": { "role": "user", "content": text } })
}

fn said(id: &str, stop: &str, block: Value) -> Value {
    json!({ "type": "assistant", "message": { "id": id, "role": "assistant", "stop_reason": stop, "content": [block] } })
}

fn text(t: &str) -> Value {
    json!({ "type": "text", "text": t })
}

fn thinking() -> Value {
    json!({ "type": "thinking", "thinking": "hm" })
}

/// A turn: its prompt `asked`, then its final message `id`, a thinking line and a text line.
fn turn(asked: &str, id: &str, answer: &str) -> Vec<Value> {
    vec![prompt(asked), said(id, "end_turn", thinking()), said(id, "end_turn", text(answer))]
}

#[tokio::test]
async fn a_turn_ending_in_a_thinking_line_then_a_text_line_sends_that_text_once() {
    let (w, dir) = chatting().await;
    writes(&w, &dir, "sess-1", &turn("好了吗", "m1", "## 做完了\n\n合进 proving 了。"));
    w.tick().await;
    let sent = cards(&w);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].1.contains("合进 proving 了。"), "{}", sent[0].1);
    assert!(!sent[0].1.contains("在问你"), "not a question: {}", sent[0].1);
    assert!(!sent[0].1.contains("(1/1)"), "one part is not numbered: {}", sent[0].1);
    w.tick().await;
    assert_eq!(cards(&w).len(), 1, "sent once");
    assert_eq!(w.doctor().await["notices"]["sent"], json!(1));
}

#[tokio::test]
async fn a_final_message_read_before_its_text_is_sent_once_its_text_is_written() {
    let (w, dir) = chatting().await;
    writes(&w, &dir, "sess-1", &[prompt("好了吗"), said("m1", "tool_use", text("still looking"))]);
    writes(&w, &dir, "sess-1", &[said("m2", "end_turn", thinking())]);
    w.tick().await;
    assert!(cards(&w).is_empty(), "neither an interim line nor a thinking line: {:?}", cards(&w));
    writes(&w, &dir, "sess-1", &[said("m2", "end_turn", text("all done"))]);
    w.tick().await;
    let sent = cards(&w);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].1.contains("all done") && !sent[0].1.contains("still looking"), "{}", sent[0].1);
}

#[tokio::test]
async fn a_long_final_message_is_split_as_the_owner_chat_s_replies_are() {
    let (w, dir) = chatting().await;
    let (first, second) = ("a".repeat(15_000), "b".repeat(10_000));
    writes(&w, &dir, "sess-1", &turn("long", "m1", &format!("{first}\n{second}")));
    w.tick().await;
    let sent = cards(&w);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(sent[0].1.contains(&first) && sent[1].1.contains(&second));
    assert!(sent[0].1.contains("(1/2)") && sent[1].1.contains("(2/2)"), "each part numbered");
}

#[tokio::test]
async fn an_ask_user_question_line_sends_one_question_with_its_options_at_once() {
    let (w, dir) = chatting().await;
    let call = json!({ "type": "tool_use", "id": "toolu_1", "name": "AskUserQuestion", "input": { "questions": [
        { "question": "先合 A 还是 B？", "header": "合并", "multiSelect": false,
          "options": [{ "label": "A", "description": "先合 A" }, { "label": "B", "description": "先合 B" }] }
    ] } });
    writes(&w, &dir, "sess-1", &[prompt("合哪个"), said("m1", "tool_use", call)]);
    w.tick().await;
    w.tick().await;
    let sent = cards(&w);
    assert_eq!(sent.len(), 1, "{sent:?}");
    let card = &sent[0].1;
    assert!(card.contains("在问你"), "{card}");
    assert!(card.contains("先合 A 还是 B？") && card.contains("先合 A") && card.contains("先合 B"), "{card}");
    assert!(card.contains("终端里回答") && card.contains("回复这条"), "{card}");
}

#[tokio::test]
async fn a_turn_the_owner_chat_typed_sends_nothing_its_answer_is_replied() {
    let (w, dir) = chatting().await;
    say(&w, "om_m1", "看看", 1_000, None);
    w.tick().await;
    answers(&w, &dir, "看过了").await;
    w.tick().await;
    w.tick().await;
    assert!(cards(&w).is_empty(), "{:?}", cards(&w));
    assert_eq!(replies(&w), vec![("om_m1".to_string(), "看过了".to_string())]);

    // A turn he typed in its terminal: the owner chat replies none of it, so it is told.
    let session = chat(&w).await["session"].as_str().unwrap().to_string();
    writes(&w, &dir, &session, &turn("你在终端里问的", "m9", "做完了"));
    w.tick().await;
    let sent = cards(&w);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].1.contains("做完了"), "{}", sent[0].1);
}

/// The owner chat types while a turn someone else started runs: Claude Code takes it into that
/// turn (a `queued_command` attachment), so the turn's end answers it. The owner chat replies
/// it once; it is not told as well. Red before one reader answered both (a tell was sent).
#[tokio::test]
async fn a_prompt_the_owner_chat_queued_into_a_running_turn_is_replied_once_and_not_told() {
    let (w, dir) = chatting().await;
    say(&w, "om_m1", "看看", 1_000, None);
    w.tick().await;
    let session = chat(&w).await["session"].as_str().unwrap().to_string();
    let queued = json!({ "type": "attachment", "attachment": { "type": "queued_command", "prompt": "看看", "commandMode": "prompt" } });
    let lines = [
        prompt("你在终端里问的"),
        said("m1", "tool_use", text("still looking")),
        queued,
        said("m2", "end_turn", thinking()),
        said("m2", "end_turn", text("看过了")),
    ];
    writes(&w, &dir, &session, &lines);
    w.tick().await;
    w.tick().await;
    assert!(cards(&w).is_empty(), "{:?}", cards(&w));
    assert_eq!(replies(&w), vec![("om_m1".to_string(), "看过了".to_string())]);
}

/// A final message whose first line holds no text, its text in the next: the owner chat replies,
/// and a tell sends, that same text.
#[tokio::test]
async fn a_final_message_empty_then_its_text_reads_the_same_for_the_owner_chat_and_a_tell() {
    let (w, dir) = chatting().await;
    say(&w, "om_m1", "看看", 1_000, None);
    w.tick().await;
    let session = chat(&w).await["session"].as_str().unwrap().to_string();
    let empty = json!({ "type": "assistant", "message": { "id": "m1", "role": "assistant", "stop_reason": "end_turn", "content": [] } });
    writes(&w, &dir, &session, &[prompt("看看"), empty, said("m1", "end_turn", text("看过了"))]);
    w.tick().await;
    w.tick().await;
    assert_eq!(replies(&w), vec![("om_m1".to_string(), "看过了".to_string())]);
    assert!(cards(&w).is_empty(), "{:?}", cards(&w));
    let m2 = json!({ "type": "assistant", "message": { "id": "m2", "role": "assistant", "stop_reason": "end_turn", "content": [] } });
    writes(&w, &dir, &session, &[prompt("你在终端里问的"), m2, said("m2", "end_turn", text("也看过了"))]);
    w.tick().await;
    let sent = cards(&w);
    assert!(sent.len() == 1 && sent[0].1.contains("也看过了"), "{sent:?}");
}

#[tokio::test]
async fn turns_written_before_the_first_read_and_an_interrupted_turn_send_nothing() {
    let w = World::new();
    let dir = w.dir.join("control");
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    writes(&w, &dir, "old", &turn("before", "m1", "written before"));
    w.app.settings_set_given(Some("feishu_owner"), Some(OWNER)).await.unwrap();
    w.app.settings_set_given(Some("owner_chat_dir"), Some(&dir.to_string_lossy())).await.unwrap();
    w.tick().await;
    w.tick().await;
    assert!(cards(&w).is_empty(), "no backlog: {:?}", cards(&w));

    let stopped = json!({ "type": "user", "interruptedMessageId": "m2", "message": { "role": "user", "content": "[Request interrupted by user]" } });
    writes(&w, &dir, "old", &[prompt("do it"), said("m2", "tool_use", text("starting")), stopped]);
    w.tick().await;
    assert!(cards(&w).is_empty(), "an interrupted turn: {:?}", cards(&w));

    writes(&w, &dir, "old", &turn("after", "m3", "written after"));
    w.tick().await;
    let sent = cards(&w);
    assert!(sent.len() == 1 && sent[0].1.contains("written after"), "{sent:?}");
}

#[tokio::test]
async fn what_is_written_while_owner_chat_dir_is_unset_is_never_sent() {
    let (w, dir) = chatting().await;
    w.app.settings_set_given(Some("owner_chat_dir"), Some("")).await.unwrap();
    w.tick().await;
    writes(&w, &dir, "sess-1", &turn("meanwhile", "m1", "while unset"));
    w.tick().await;
    w.app.settings_set_given(Some("owner_chat_dir"), Some(&dir.to_string_lossy())).await.unwrap();
    w.tick().await;
    w.tick().await;
    assert!(cards(&w).is_empty(), "{:?}", cards(&w));
}

#[tokio::test]
async fn a_tell_that_fails_is_tried_each_tick_and_past_its_bound_is_a_finding() {
    let (w, dir) = chatting().await;
    w.app.settings_set_given(Some("feishu_owner"), Some("ou_nobody")).await.unwrap();
    writes(&w, &dir, "sess-1", &turn("好了吗", "m1", "好了"));
    w.tick().await;
    assert!(w.findings().await.iter().all(|f| !f["key"].as_str().unwrap().starts_with("notice:tell:")), "not yet");
    w.advance(35);
    w.tick().await;
    let found = w.findings().await;
    assert!(found.iter().any(|f| f["key"].as_str().unwrap().starts_with("notice:tell:")), "{found:?}");
}

#[tokio::test]
async fn the_owner_s_reply_quoting_a_tell_goes_to_the_owner_chat_with_the_quoted_text_first() {
    let (w, dir) = chatting().await;
    writes(&w, &dir, "sess-ctl", &turn("v2?", "m1", "要不要把 v2 也发了？"));
    w.tick().await;
    let (card, _) = cards(&w)[0].clone();

    say(&w, "om_r1", "发吧", 2_000, Some(&card));
    w.tick().await;
    let handle = chat(&w).await["terminal"].as_str().expect("a chat terminal opened").to_string();
    let typed = terminal(&w, &handle).sent.last().cloned().expect("a prompt typed");
    assert!(typed.starts_with("回复你在终端里说的："), "{typed}");
    let (quoted, his) = (typed.find("要不要把 v2 也发了？").unwrap(), typed.find("发吧").unwrap());
    assert!(quoted < his, "the quoted text first: {typed}");
}

#[tokio::test]
async fn with_no_owner_chat_a_reply_quoting_a_tell_is_told_to_answer_in_the_terminal() {
    let (w, dir) = chatting().await;
    writes(&w, &dir, "sess-ctl", &turn("which", "m1", "先合哪个？"));
    w.tick().await;
    let (card, _) = cards(&w)[0].clone();
    w.app.settings_set_given(Some("owner_chat_dir"), Some("")).await.unwrap();
    say(&w, "om_r1", "A", 2_000, Some(&card));
    w.tick().await;
    let replied = replies(&w);
    assert!(replied.len() == 1 && replied[0].0 == "om_r1" && replied[0].1.contains("请在终端里回答"), "{replied:?}");
}
