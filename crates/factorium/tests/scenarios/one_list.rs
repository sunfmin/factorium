//! Idle work files one issue a checkout, its tasks a list (ADR 0014): a run
//! files it, rewrites it while no worker has started it, and leaves it be
//! once one has; its worker hands in what it did when the tasks window
//! closes; a task it left with a why is not listed again.

use serde_json::{Value, json};

use crate::fixture::{World, comments, id, worker};
use crate::idle::{finds_tasks, next};

/// A checkout `web` with a kit, whose tasks line prints what the file
/// answered holds, its declaration on proving too.
async fn web(w: &World) -> std::path::PathBuf {
    let answer = finds_tasks(w).await;
    w.git(&w.dir.join("edit"), &["push", "-q", "origin", "main:proving"]).unwrap();
    w.kit().await;
    answer
}

/// A green run by hand.
async fn run(w: &World) -> Value {
    let run = w.run().idle_now("web").await.unwrap();
    assert_eq!(run["green"], true, "{run}");
    run
}

/// The files of each task issue `n` lists, in order.
async fn listed(w: &World, n: u64) -> Vec<String> {
    let issue = w.app.issue_show("web", n).await.unwrap();
    let tasks = issue["tasks"].as_array().unwrap_or_else(|| panic!("no tasks: {issue}"));
    tasks.iter().map(|t| t["files"][0].as_str().unwrap().to_string()).collect()
}

fn brief(w: &World, name: &str) -> String {
    std::fs::read_to_string(w.data().brief(name)).unwrap()
}

#[tokio::test]
async fn a_run_with_five_tasks_files_one_issue_holding_each_ones_whole_text_in_order() {
    let w = World::new();
    let answer = web(&w).await;
    let fit = next(&[("deepen", "a.rs"), ("deepen", "b.rs"), ("redundant-test", "t.rs"), ("deepen", "a.rs")]);
    // After a line of its own, an answer that names what read it.
    let rose = json!({ "kind": "crate-lines", "files": ["c.rs"], "summary": "crates/c: rose", "accept": "./gate.sh" });
    let lines = json!({ "by": "lines.sh", "tasks": [rose] });
    std::fs::write(&answer, format!("{fit}\ntruefit 0.1.5\n{lines}\n")).unwrap();
    assert_eq!(run(&w).await["filed"], json!([1]));
    let issue = w.app.issue_show("web", 1).await.unwrap();
    assert_eq!(issue["title"], "5 idle tasks: deepen, redundant-test, crate-lines");
    assert_eq!(listed(&w, 1).await, ["a.rs", "b.rs", "t.rs", "a.rs", "c.rs"]);
    let body = issue["body"].as_str().unwrap();
    assert!(body.contains(&w.remote_tip("web", "main")), "{body}");
    let sections: Vec<&str> = body.split("\n## Task ").skip(1).collect();
    assert_eq!(sections.len(), 5, "{body}");
    let mut printed = serde_json::from_str::<Value>(&fit).unwrap()["tasks"].as_array().unwrap().clone();
    printed.push(rose);
    for (i, (section, task)) in sections.iter().zip(&printed).enumerate() {
        let (from, read) = if i == 4 { ("lines.sh", "`lines.sh`") } else { ("slimfit", "`slimfit 0.1.16`") };
        let head =
            format!("{}: {from} {}: {}\n", i + 1, task["kind"].as_str().unwrap(), task["summary"].as_str().unwrap());
        assert!(section.starts_with(&head) && section.contains(read), "{head}{section}");
        let text = section.split("```json\n").nth(1).unwrap().split("\n```").next().unwrap();
        assert_eq!(&serde_json::from_str::<Value>(text).unwrap(), task, "the whole task");
    }
}

#[tokio::test]
async fn a_run_before_it_starts_rewrites_its_list_and_one_that_finds_none_closes_it() {
    let w = World::new();
    let answer = web(&w).await;
    std::fs::write(&answer, next(&[("deepen", "a.rs"), ("deepen", "b.rs")])).unwrap();
    run(&w).await;
    w.mark_urgent("web", 1, true).await.unwrap();
    std::fs::write(&answer, next(&[("deepen", "b.rs"), ("slow-test", "c.rs")])).unwrap();
    let again = run(&w).await;
    assert_eq!((again["filed"].clone(), again["relisted"].clone()), (json!([]), json!(1)), "{again}");
    assert_eq!(listed(&w, 1).await, ["b.rs", "c.rs"], "a task gone since is gone from it");
    let issue = w.app.issue_show("web", 1).await.unwrap();
    assert_eq!(
        (issue["title"].clone(), issue["urgent"].clone()),
        (json!("2 idle tasks: deepen, slow-test"), json!(true))
    );
    assert!(!issue["body"].as_str().unwrap().contains("a.rs"), "{issue}");

    // Left to a person, it is the person's: nothing is filed beside it.
    w.app.issue_wait_for_human("web", 1, "which first?").await.unwrap();
    std::fs::write(&answer, next(&[("deepen", "d.rs")])).unwrap();
    let held = run(&w).await;
    assert_eq!((held["filed"].clone(), held["relisted"].clone()), (json!([]), json!(null)), "{held}");
    assert_eq!(listed(&w, 1).await, ["b.rs", "c.rs"]);
    w.app.issue_ready("web", 1).await.unwrap();

    std::fs::write(&answer, next(&[])).unwrap();
    let none = run(&w).await;
    assert_eq!((none["filed"].clone(), none["closed"].clone()), (json!([]), json!([1])), "{none}");
    assert_eq!(w.app.issue_list(Some("web"), false).await.unwrap(), json!([]));
}

#[tokio::test]
async fn a_run_while_it_is_worked_on_files_nothing_nor_once_its_worker_ended() {
    let w = World::new();
    let answer = web(&w).await;
    w.app.settings_set_given(Some("tasks_window"), Some("off")).await.unwrap();
    std::fs::write(&answer, next(&[("deepen", "a.rs"), ("deepen", "b.rs")])).unwrap();
    run(&w).await;
    assert_eq!(w.tick().await.started.unwrap()["issue"], "web#1");
    assert!(!brief(&w, "web-1-1").contains("The tasks window"), "off, it closes never");
    let was = w.app.issue_show("web", 1).await.unwrap()["body"].clone();
    std::fs::write(&answer, next(&[("slow-test", "c.rs")])).unwrap();
    for when in ["worked on", "its worker ended, its worktree kept"] {
        let none = run(&w).await;
        assert_eq!((none["filed"].clone(), none["relisted"].clone()), (json!([]), json!(null)), "{when}: {none}");
        assert_eq!(w.app.issue_show("web", 1).await.unwrap()["body"], was, "{when}");
        w.app.issue_wait_for_human("web", 1, "stop").await.unwrap();
        w.app.issue_ready("web", 1).await.unwrap();
    }
}

/// The world's clock opens at 08:00 UTC: 07:30 the next day is in the window.
#[tokio::test]
async fn the_window_closing_mid_list_lands_what_is_done_and_the_next_run_lists_the_rest_but_one_left() {
    let w = World::new();
    let answer = web(&w).await;
    w.app.settings_set(Some("silent_bound"), Some(100_000)).await.unwrap();
    w.advance(24 * 60 - 30);
    // Two tasks of one kind and file are two: the left one's words tell it from the other.
    let slow = |test: &str, s: &str| json!({ "kind": "slow-test", "files": ["b.rs"], "summary": format!("{test} takes {s}s") });
    let said = |tasks: Value| json!({ "by": "fit", "tasks": tasks }).to_string();
    let deepen = json!({ "kind": "deepen", "files": ["a.rs"], "summary": "a.rs: 316 lines" });
    let all = json!([deepen, slow("one", "4.1"), slow("two", "3.2"), slow("three", "2.0")]);
    std::fs::write(&answer, said(all)).unwrap();
    run(&w).await;
    // Keeps the checkout busy, so only the hand promotes.
    w.app.issue_add("web", "b", "body", false, &[]).await.unwrap();
    w.tick().await;
    w.tick().await;
    let told = brief(&w, "web-1-1");
    assert!(told.contains("The tasks window") && told.contains("2027-01-16 08:00 +00:00"), "{told}");
    assert!(!brief(&w, "web-2-1").contains("The tasks window"), "an issue of no tasks has none");
    let wk = w.worker_on("web", 1).await;
    let left =
        "Two went so:\nLeft task 2: it holds the only run of the real clock\nLeft task 9: no such task\nLeft task 3:";
    w.app.worker_comment(id(&wk), left).await.unwrap();
    w.app.issue_comment("web", 1, "Left task 4: said by no worker").await.unwrap();
    w.advance(31);
    w.lands("web", 1, "a").await;

    // Its numbers moved, a commit's among them: the same task still.
    let rest = json!([slow("one", "5.75"), slow("two", "3.3"), slow("three", "2.1")]);
    std::fs::write(&answer, said(rest)).unwrap();
    assert_eq!(run(&w).await["filed"], json!([]), "its landing is not in the tip read");
    w.app.promote("web").await.unwrap();
    assert_eq!(run(&w).await["filed"], json!([3]));
    let issue = w.app.issue_show("web", 3).await.unwrap();
    let body = issue["body"].as_str().unwrap();
    assert!(body.contains("two takes 3.3s") && body.contains("three takes 2.1s"), "not begun, listed again: {body}");
    assert!(!body.contains("one takes"), "left with a why, not listed again: {body}");
}

#[tokio::test]
async fn one_started_outside_the_window_is_given_no_close() {
    let w = World::new();
    let answer = web(&w).await;
    std::fs::write(&answer, next(&[("deepen", "a.rs")])).unwrap();
    run(&w).await;
    w.mark_urgent("web", 1, true).await.unwrap();
    assert_eq!(w.tick().await.started.unwrap()["issue"], "web#1", "urgent, at 08:00");
    assert_eq!(worker(&w.app).await["number"], 1);
    assert!(!brief(&w, "web-1-1").contains("The tasks window"));
}

/// Issues of one task each, as versions before the list filed them.
#[tokio::test]
async fn single_tasks_issues_waiting_are_folded_into_the_one_and_closed_and_one_under_way_is_left() {
    let w = World::new();
    let answer = web(&w).await;
    for file in ["a.rs", "b.rs", "c.rs", "d.rs"] {
        w.app.issue_add("web", &format!("slimfit deepen: {file}"), "body", false, &[]).await.unwrap();
    }
    w.single_tasks_as_code_before_the_list_filed_them("deepen");
    assert_eq!(w.tick().await.started, None, "held by the window, as idle work's");
    // The tick can start idle work. Let the next tick collect it before the manual run.
    crate::fixture::bounded("the first idle run ending", w.app.beside_ended()).await;
    w.mark_urgent("web", 1, true).await.unwrap();
    assert_eq!(w.tick().await.started.unwrap()["issue"], "web#1");
    w.mark_urgent("web", 3, true).await.unwrap();
    let found = next(&[("deepen", "slimfit deepen: a.rs"), ("deepen", "slimfit deepen: b.rs"), ("slow-test", "e.rs")]);
    std::fs::write(&answer, found).unwrap();
    let folded = run(&w).await;
    let did = (folded["filed"].clone(), folded["relisted"].clone(), folded["closed"].clone());
    assert_eq!(did, (json!([]), json!(3), json!([2, 4])), "the urgent one becomes the one: {folded}");
    assert_eq!(listed(&w, 3).await, ["slimfit deepen: b.rs", "e.rs"], "not the one under way");
    for n in [2, 4] {
        let one = w.app.issue_show("web", n).await.unwrap();
        assert_eq!(one["status"], "closed", "{one}");
        assert!(one["reason"].as_str().unwrap().contains("web#3"), "its reason names the one: {one}");
    }
    assert_eq!(w.worker_on("web", 1).await["status"], "working", "one under way is left");
    assert_eq!(comments(&w.app.issue_show("web", 1).await.unwrap()), Vec::<Value>::new());
}
