//! What a session run in a directory said to its user, read from its file a
//! piece at a time: each turn's prompt, its final message once ended, and
//! each question it asks; how far its lines are read for good.

use factorium_harness::{Harness, Question, Spoke};
use serde_json::{Value, json};

const AT: &str = "2027-01-15T08:00:00.000Z";

fn claude() -> Harness {
    Harness::read("claude-code").unwrap()
}

fn lines(values: &[Value]) -> String {
    values.iter().map(|v| format!("{v}\n")).collect()
}

fn prompt(text: &str) -> Value {
    json!({ "type": "user", "timestamp": AT, "isSidechain": false, "message": { "role": "user", "content": text } })
}

fn said(id: &str, stop: &str, block: Value) -> Value {
    json!({ "type": "assistant", "timestamp": AT, "isSidechain": false, "message": { "id": id, "role": "assistant", "stop_reason": stop, "content": [block] } })
}

fn text(t: &str) -> Value {
    json!({ "type": "text", "text": t })
}

fn at() -> u64 {
    1_800_000_000
}

#[test]
fn a_turn_ending_in_a_thinking_line_then_a_text_line_is_its_final_message_s_text() {
    let think = said("m2", "end_turn", json!({ "type": "thinking", "thinking": "hm" }));
    let file = lines(&[
        prompt("how is it"),
        said("m1", "tool_use", text("still looking")),
        json!({ "type": "user", "timestamp": AT, "message": { "role": "user", "content": [{ "type": "tool_result", "content": "ok" }] } }),
        think.clone(),
        said("m2", "end_turn", text("all done")),
    ]);
    let read = claude().spoke(&file).unwrap();
    let (Spoke::Prompted { text: p, .. }, Spoke::Ended { id, text: t, .. }) = (&read.spoke[0], &read.spoke[1]) else {
        panic!("{:?}", read.spoke)
    };
    assert_eq!((p.as_str(), id.as_str(), t.as_str(), read.spoke.len()), ("how is it", "m2", "all done", 2));
    assert_eq!(read.read, file.len(), "every line read for good");

    // Read between the final message's two lines: nothing ended yet, and the
    // read stops before that message, so the next read takes it whole.
    let early = lines(&[prompt("how is it"), think]);
    let read = claude().spoke(&early).unwrap();
    assert_eq!(read.spoke.len(), 1, "{:?}", read.spoke);
    assert_eq!(read.read, lines(&[prompt("how is it")]).len());
}

#[test]
fn a_line_not_whole_yet_is_not_read() {
    let file = lines(&[prompt("hi")]);
    let half = format!("{file}{{\"type\":\"assist");
    let read = claude().spoke(&half).unwrap();
    assert_eq!(read.read, file.len());
}

#[test]
fn an_interrupted_turn_ends_with_nothing_said() {
    let file = lines(&[
        prompt("do it"),
        said("m1", "tool_use", text("starting")),
        json!({ "type": "user", "timestamp": AT, "interruptedMessageId": "m1", "message": { "role": "user", "content": "[Request interrupted by user]" } }),
    ]);
    let read = claude().spoke(&file).unwrap();
    assert!(read.spoke.iter().all(|s| !matches!(s, Spoke::Ended { .. })), "{:?}", read.spoke);
    assert_eq!(read.spoke.len(), 1, "only its prompt: {:?}", read.spoke);
}

#[test]
fn a_subagent_s_lines_say_nothing() {
    let mut side = said("s1", "end_turn", text("a subagent's"));
    side["isSidechain"] = json!(true);
    let read = claude().spoke(&lines(&[side])).unwrap();
    assert!(read.spoke.is_empty(), "{:?}", read.spoke);
}

#[test]
fn an_ask_user_question_call_is_a_question_with_its_options() {
    let call = json!({ "type": "tool_use", "id": "toolu_1", "name": "AskUserQuestion", "input": { "questions": [
        { "question": "先合 A 还是 B？", "header": "合并", "multiSelect": false,
          "options": [{ "label": "A", "description": "先合 A" }, { "label": "B", "description": "先合 B" }] }
    ] } });
    let read = claude().spoke(&lines(&[prompt("which"), said("m1", "tool_use", call)])).unwrap();
    let Some(Spoke::Asked { id, questions, .. }) = read.spoke.get(1) else { panic!("{:?}", read.spoke) };
    assert_eq!(id, "toolu_1");
    let want = Question {
        header: "合并".into(),
        question: "先合 A 还是 B？".into(),
        options: vec![("A".into(), "先合 A".into()), ("B".into(), "先合 B".into())],
        multi: false,
    };
    assert_eq!(questions, &vec![want]);
}

#[test]
fn the_files_of_sessions_run_in_a_directory_are_its_project_s() {
    let kept = std::env::temp_dir().join(format!("factorium-spoke-files-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&kept);
    let home = claude().home(&kept, None, &kept);
    claude().chat_stand_in(&home, ("/w/control", "s1"), Some("hi"), None, false, at()).unwrap();
    claude().chat_stand_in(&home, ("/w/other", "s2"), Some("hi"), None, false, at()).unwrap();
    let files = claude().session_files(&home, "/w/control");
    let names: Vec<String> = files.iter().map(|f| f.file_name().unwrap().to_string_lossy().into_owned()).collect();
    assert_eq!(names, ["s1.jsonl"]);
    let _ = std::fs::remove_dir_all(&kept);
}
