//! `factorium changes`: the log read from a cursor on, each event one
//! change naming what it is of as the other answers do, and a read's
//! cursor to follow on from, through the built binary.

use std::io::{BufRead, BufReader};
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Value, json};

use crate::binary::{Dir, bin, run, sh};

/// A host with the checkout `web` on its list.
fn host() -> Dir {
    let dir = Dir::new();
    sh(
        &dir.0,
        "git init -q -b main seed && cd seed && git commit -q --allow-empty -m start && cd .. && git clone -q seed web",
    );
    assert!(run(&dir, &["checkout", "add", "web", dir.0.join("web").to_str().unwrap()]).0);
    dir
}

/// `changes --limit 0`'s cursor: the log's current one.
fn now(dir: &Dir) -> String {
    let (ok, head) = run(dir, &["changes", "--limit", "0"]);
    assert_eq!((ok, head["changes"].clone()), (true, json!([])), "{head}");
    head["cursor"].as_str().unwrap_or_else(|| panic!("no cursor: {head}")).to_owned()
}

#[test]
fn changes_since_a_cursor_answer_what_committed_after_it_in_order_each_naming_its_issue() {
    let dir = host();
    let c = now(&dir);
    assert!(run(&dir, &["issue", "add", "web", "Fix it", "--body-file", "body"]).0);
    assert!(run(&dir, &["issue", "comment", "web", "1", "looked"]).0);

    let (ok, since) = run(&dir, &["changes", "--since", &c, "--kind", "issue"]);
    assert!(ok, "{since}");
    let events: Vec<&str> = since["changes"].as_array().unwrap().iter().map(|e| e["event"].as_str().unwrap()).collect();
    assert_eq!(events, ["IssueOpened", "IssueCommented"], "{since}");
    for change in since["changes"].as_array().unwrap() {
        assert_eq!(
            (change["kind"].clone(), change["checkout"].clone(), change["number"].clone()),
            (json!("issue"), json!("web"), json!(1))
        );
        assert!(change["at"].is_i64() && change["id"].is_string() && change["cursor"].is_string(), "{change}");
    }
    assert_eq!(since["changes"][1]["data"]["text"], json!("looked"), "{since}");
    // Its cursor reads on from the last: nothing since.
    let next = since["cursor"].as_str().unwrap();
    let (ok, after) = run(&dir, &["changes", "--since", next]);
    assert_eq!((ok, after["changes"].clone(), after["cursor"].clone()), (true, json!([]), json!(next)), "{after}");
    // Every kind, a page at a time, from the log's start: the checkout's own changes name it too.
    let (_, first) = run(&dir, &["changes", "--limit", "1"]);
    assert_eq!(
        (first["changes"][0]["kind"].clone(), first["changes"][0]["checkout"].clone()),
        (json!("checkout"), json!("web")),
        "{first}"
    );
    assert_eq!(first["cursor"], first["changes"][0]["cursor"]);
}

#[test]
fn a_cursor_factorium_did_not_hand_out_is_refused_with_its_fix() {
    let dir = Dir::new();
    let (ok, refused) = run(&dir, &["changes", "--since", "garbage"]);
    assert_eq!((ok, refused["error"]["code"].clone()), (false, json!("bad_cursor")), "{refused}");
    assert!(refused["error"]["message"].as_str().unwrap().contains("changes --limit 0"), "{refused}");
}

#[test]
fn a_read_of_an_object_answers_the_cursor_it_read_at() {
    let dir = host();
    assert!(run(&dir, &["issue", "add", "web", "Fix it", "--body-file", "body"]).0);
    let c = now(&dir);
    for read in
        [&["issue", "show", "web", "1"][..], &["issue", "show", "web", "1", "--brief"], &["workers"], &["doctor"]]
    {
        let (_, answer) = run(&dir, read);
        assert_eq!(answer["cursor"], json!(c), "{read:?}: {answer}");
    }
}

#[test]
fn changes_follow_streams_a_change_as_it_commits_and_ends_quietly_when_its_reader_goes() {
    let dir = host();
    let mut follow = bin(&dir);
    let mut follow = follow
        .args(["changes", "--follow", "--kind", "issue"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let mut lines = BufReader::new(follow.stdout.take().unwrap());
    let reader = std::thread::spawn(move || {
        let mut line = String::new();
        lines.read_line(&mut line).unwrap();
        tx.send(line).unwrap();
        // `| head -1`: the reader goes after its one line.
    });
    assert!(run(&dir, &["issue", "add", "web", "Fix it", "--body-file", "body"]).0);
    let line = rx.recv_timeout(Duration::from_secs(10)).expect("the issue's change, streamed");
    let event: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(
        (event["event"]["event"].clone(), event["event"]["number"].clone()),
        (json!("IssueOpened"), json!(1)),
        "{line}"
    );
    reader.join().unwrap();
    // The next change finds no reader: it ends, exit 0, nothing on stderr.
    assert!(run(&dir, &["issue", "add", "web", "Then this", "--body-file", "body"]).0);
    let out = follow.wait_with_output().unwrap();
    assert_eq!((out.status.code(), String::from_utf8_lossy(&out.stderr).into_owned()), (Some(0), String::new()));
}
