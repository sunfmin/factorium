//! The turns of a session run in a directory, read from its file a piece at
//! a time: each turn's prompt, whether the owner chat typed it, its final
//! message once ended, and each question it asks; how far its lines are read
//! for good.

use factorium_harness::{Ending, Given, Harness, Question, Turns};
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

fn read(text: &str) -> Turns {
    claude().turns(text, &[], false).unwrap()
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
    let read = read(&file);
    let [turn] = &read.turns[..] else { panic!("{:?}", read.turns) };
    let Some(Ending::Final { id, .. }) = &turn.ended else { panic!("{turn:?}") };
    assert_eq!((turn.prompt.as_deref(), id.as_str(), turn.text.as_str()), (Some("how is it"), "m2", "all done"));
    assert_eq!(read.read, file.len(), "every line read for good");

    // Read between the final message's two lines: nothing ended yet, and the
    // read stops before that message, so the next read takes it whole.
    let early = lines(&[prompt("how is it"), think]);
    let read = self::read(&early);
    assert!(read.turns.len() == 1 && read.turns[0].ended.is_none(), "{:?}", read.turns);
    assert_eq!(read.read, lines(&[prompt("how is it")]).len());
}

#[test]
fn a_line_not_whole_yet_is_not_read() {
    let file = lines(&[prompt("hi")]);
    let half = format!("{file}{{\"type\":\"assist");
    let read = read(&half);
    assert_eq!(read.read, file.len());
}

#[test]
fn an_interrupted_turn_ends_stopped() {
    let file = lines(&[
        prompt("do it"),
        said("m1", "tool_use", text("starting")),
        json!({ "type": "user", "timestamp": AT, "interruptedMessageId": "m1", "message": { "role": "user", "content": "[Request interrupted by user]" } }),
    ]);
    let read = read(&file);
    assert!(read.turns.len() == 1 && read.turns[0].ended == Some(Ending::Stopped), "{:?}", read.turns);
}

#[test]
fn a_subagent_s_lines_say_nothing() {
    let mut side = said("s1", "end_turn", text("a subagent's"));
    side["isSidechain"] = json!(true);
    let read = read(&lines(&[side]));
    assert!(read.turns.is_empty(), "{:?}", read.turns);
}

#[test]
fn an_ask_user_question_call_is_a_question_with_its_options() {
    let call = json!({ "type": "tool_use", "id": "toolu_1", "name": "AskUserQuestion", "input": { "questions": [
        { "question": "先合 A 还是 B？", "header": "合并", "multiSelect": false,
          "options": [{ "label": "A", "description": "先合 A" }, { "label": "B", "description": "先合 B" }] }
    ] } });
    let read = read(&lines(&[prompt("which"), said("m1", "tool_use", call)]));
    let Some(asking) = read.turns.first().and_then(|t| t.asked.first()) else { panic!("{:?}", read.turns) };
    let (id, questions) = (&asking.id, &asking.questions);
    assert_eq!(id, "toolu_1");
    let want = Question {
        header: "合并".into(),
        question: "先合 A 还是 B？".into(),
        options: vec![("A".into(), "先合 A".into()), ("B".into(), "先合 B".into())],
        multi: false,
    };
    assert_eq!(questions, &vec![want]);
}

/// A prompt the owner chat gave, typed while a turn ran, is taken into that
/// turn as a `queued_command` attachment: the turn is the owner chat's.
#[test]
fn a_turn_the_owner_chat_queued_a_prompt_into_is_its() {
    let queued = json!({ "type": "attachment", "timestamp": AT, "isSidechain": false,
        "attachment": { "type": "queued_command", "prompt": "看看", "commandMode": "prompt" } });
    let file = lines(&[
        prompt("someone else's"),
        said("m1", "tool_use", text("looking")),
        queued,
        said("m2", "end_turn", text("done")),
    ]);
    let given = [Given { text: "看看", since: at() }];
    let turns = claude().turns(&file, &given, false).unwrap().turns;
    assert!(turns.len() == 1 && turns[0].by_chat && turns[0].text == "done", "{turns:?}");
    let turns = claude().turns(&file, &[Given { text: "看看", since: at() + 1 }], false).unwrap().turns;
    assert!(!turns[0].by_chat, "taken before it was given: {turns:?}");

    // Read from the line after its prompt, the turn running there is whose the caller says.
    let rest = lines(&[said("m2", "end_turn", text("done"))]);
    assert!(claude().turns(&rest, &[], true).unwrap().turns[0].by_chat);
    assert!(!claude().turns(&rest, &[], false).unwrap().turns[0].by_chat);
}

/// A final message's first line holds no text, its next does: the turn
/// ends with that text, read whole or a line at a time.
#[test]
fn a_final_message_empty_then_its_text_ends_with_that_text() {
    let empty = json!({ "type": "assistant", "timestamp": AT, "isSidechain": false, "message": { "id": "m1", "role": "assistant", "stop_reason": "end_turn", "content": [] } });
    let head = lines(&[prompt("hi"), empty]);
    let first = read(&head);
    assert!(first.turns[0].ended.is_none() && first.read == lines(&[prompt("hi")]).len(), "{first:?}");
    let file = format!("{head}{}", lines(&[said("m1", "end_turn", text("hello"))]));
    let whole = read(&file);
    let rest = claude().turns(&file[first.read..], &[], false).unwrap();
    for turn in [&whole.turns[0], &rest.turns[0]] {
        assert!(
            matches!(&turn.ended, Some(Ending::Final { id, .. }) if id == "m1") && turn.text == "hello",
            "{turn:?}"
        );
    }
}

#[test]
fn the_files_of_sessions_run_in_a_directory_are_its_project_s() {
    let kept = std::env::temp_dir().join(format!("factorium-turns-files-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&kept);
    let home = claude().home(&kept, None, &kept);
    claude().chat_stand_in(&home, ("/w/control", "s1"), Some("hi"), None, false, at()).unwrap();
    claude().chat_stand_in(&home, ("/w/other", "s2"), Some("hi"), None, false, at()).unwrap();
    let files = claude().session_files(&home, "/w/control");
    let names: Vec<String> = files.iter().map(|f| f.file_name().unwrap().to_string_lossy().into_owned()).collect();
    assert_eq!(names, ["s1.jsonl"]);
    let _ = std::fs::remove_dir_all(&kept);
}
