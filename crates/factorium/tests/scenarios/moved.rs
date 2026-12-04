//! `issue move | take | moved` (`issue move --help`): one issue handed to
//! another host's factorium over a pipe factorium does not run. Here the
//! pipe between two hosts is two worlds' databases: what `move` answers
//! here is what `take` reads there, and what `take` answers is what
//! `moved` reads here, a refusal as the binary prints one.

use factorium::Refusal;
use factorium::host::Host;
use factorium_domain::issue;
use factorium_harness::account::this_machine as here;
use serde_json::{Value, json};

use crate::fixture::{World, comments, worker, worktree};

const BRANCH: &str = "factorium/move/web-1";

/// `web`'s issue 1, with a body and a comment of the owner's, a quote
/// in it; a worker at work on it if `started`.
async fn issue(w: &World, started: bool) {
    w.checkout("web").await;
    w.kit().await;
    w.app.issue_add("web", "Make the screen tests run", "Run `scripts/screen-tests.sh`.", false, &[]).await.unwrap();
    w.app.issue_comment("web", 1, "Use the small screen: it's quicker.").await.unwrap();
    if started {
        w.tick().await;
    }
}

/// What a command prints on stdout, as the binary prints it: its answer,
/// or `{"error": …}`.
fn printed(a: &Result<Value, Refusal>) -> String {
    match a {
        Ok(v) => v.to_string(),
        Err(r) => json!({ "error": r }).to_string(),
    }
}

/// The pipe `issue move web <n> | (there) issue take | issue moved web <n>`:
/// what each of the three answered.
async fn pipe(w: &World, there: &World, n: u64) -> [Result<Value, Refusal>; 3] {
    let moved = w.app.issue_move("web", n).await;
    let taken = there.app.issue_take(&printed(&moved)).await;
    let closed = w.app.issue_moved("web", n, &printed(&taken)).await;
    [moved, taken, closed]
}

/// What `web`'s issue 1 shows here, but its `spent` (which moves with the clock).
async fn shown(w: &World) -> Value {
    let mut shown = w.app.issue_show("web", 1).await.unwrap();
    shown.as_object_mut().unwrap().remove("spent");
    shown
}

#[tokio::test]
async fn a_worker_moves_with_its_commits_and_its_changes_and_goes_on_there() {
    let (w, there) = (World::new(), World::new());
    issue(&w, true).await;
    let tree = worktree(&worker(&w.app).await);
    w.commit(&tree, "done.txt", "committed here");
    std::fs::write(tree.join("wip.txt"), "not committed").unwrap();
    there.checkout_of(&w, "web").await;
    // A move tried before left its branch on origin: this one replaces it.
    let repo = w.dir.join("repos").join("web");
    w.git(&repo, &["push", "--quiet", "origin", &format!("HEAD:refs/heads/{BRANCH}")]).unwrap();

    let [moved, taken, closed] = pipe(&w, &there, 1).await;
    let (moved, taken, closed) = (moved.unwrap(), taken.unwrap(), closed.unwrap());
    assert_eq!((&moved["kind"], &moved["version"]), (&json!("factorium.moved"), &json!(1)), "{moved:#}");
    assert_eq!((&taken["kind"], &taken["version"]), (&json!("factorium.taken"), &json!(1)), "{taken:#}");
    assert_eq!(moved["from"], json!(format!("{} web#1", here().unwrap())), "{moved:#}");
    assert_eq!(moved["branch"], json!(BRANCH));
    assert_eq!(moved["comments"][0]["text"], json!("Use the small screen: it's quicker."), "{moved:#}");
    assert_eq!(taken["moved_to"], json!(format!("{} web#1", here().unwrap())), "{taken:#}");
    assert_eq!(closed["moved_to"], taken["moved_to"]);

    let tip = w.remote_tip("web", BRANCH);
    assert_eq!(moved["commit"], json!(tip), "the branch on origin is the move's commit");
    let remote = w.dir.join("remotes").join("web.git");
    let at = |file: &str| w.git(&remote, &["show", &format!("{tip}:{file}")]);
    assert_eq!(at("done.txt").as_deref(), Ok("committed here"), "it holds the commits");
    assert_eq!(at("wip.txt").as_deref(), Ok("not committed"), "and the changes not committed");

    assert_eq!(w.app.workers(false).await.unwrap()["workers"], json!([]), "its worker ended");
    assert!(tree.join("wip.txt").exists(), "its worktree is kept");
    let status = w.git(&tree, &["status", "--porcelain"]).unwrap();
    assert_eq!(status, "?? wip.txt", "as it was: nothing committed in it");

    let shown_here = w.app.issue_show("web", 1).await.unwrap();
    assert_eq!(shown_here["status"], json!("closed"));
    let said = comments(&shown_here).last().unwrap()["text"].as_str().unwrap().to_string();
    assert!(said.contains(&format!("`{} web#1`", here().unwrap())) && said.contains(BRANCH), "{said}");

    let filed = there.app.issue_show("web", 1).await.unwrap();
    assert_eq!(filed["status"], json!("ready"), "{filed:#}");
    assert_eq!(filed["title"], json!("Make the screen tests run"));
    let body = filed["body"].as_str().unwrap();
    for part in [
        "Run `scripts/screen-tests.sh`.",
        &format!("Moved here from `{} web#1` by `factorium issue move`", here().unwrap()),
        &format!("`{BRANCH}`, at {tip}: merge it into your branch first"),
        "owner, ",
        "> Use the small screen: it's quicker.",
    ] {
        assert!(body.contains(part), "the body carries {part:?}: {body}");
    }
}

#[tokio::test]
async fn an_issue_no_worktree_holds_moves_with_no_branch() {
    let (w, there) = (World::new(), World::new());
    issue(&w, false).await;
    w.app.issue_add("web", "first", "body", false, &[]).await.unwrap();
    w.app.issue_block("web", 1, issue::Blocker::Here(2), Some("needs its change"), false).await.unwrap();
    there.checkout_of(&w, "web").await;

    let [moved, _, closed] = pipe(&w, &there, 1).await;
    assert_eq!(moved.unwrap()["branch"], json!(null));
    closed.unwrap();
    let remote = w.dir.join("remotes").join("web.git");
    assert!(w.git(&remote, &["rev-parse", "--verify", BRANCH]).is_err(), "no branch is pushed");
    let body = there.app.issue_show("web", 1).await.unwrap()["body"].as_str().unwrap().to_string();
    assert!(body.contains("It carried no work"), "{body}");
    let stayed = "none of which travelled (its paths and numbers are that host's): blocked by #2.";
    assert!(body.contains(stayed), "{body}");
    assert_eq!(w.app.issue_show("web", 1).await.unwrap()["status"], json!("closed"));
}

#[tokio::test]
async fn a_move_the_other_host_cannot_take_files_nothing_there_and_waits_here_until_ready() {
    // There: no checkout `web`; a `web` of another origin.
    let (none, other) = (World::new(), World::new());
    other.checkout("web").await;
    let cases = [
        (&none, "no_checkout", "this host's factorium has no checkout web"),
        (&other, "other_origin", "this host's web ("),
    ];
    for (there, code, said) in cases {
        let w = World::new();
        issue(&w, true).await;
        let tree = worktree(&worker(&w.app).await);
        w.commit(&tree, "done.txt", "committed here");

        let [moved, taken, closed] = pipe(&w, there, 1).await;
        moved.unwrap();
        let r = taken.unwrap_err();
        assert!(r.code == code && r.message.contains(said), "{code}, {said:?}: {r}");
        let r = closed.unwrap_err();
        assert!(r.code == "not_taken" && r.message.contains(code), "{r}");

        let waits = shown(&w).await;
        assert_eq!(waits["status"], json!("waiting_for_human"), "{code}: {waits:#}");
        assert_eq!(w.app.workers(false).await.unwrap()["workers"], json!([]), "{code}: its worker ended");
        assert!(tree.join("done.txt").exists(), "{code}: its worktree is kept");
        assert!(!w.remote_tip("web", BRANCH).is_empty(), "{code}: its work is on origin");
        // Nothing on stdin (the pipe broke before take answered), or what is
        // not take's answer: refused, nothing changed here.
        let answers = [
            ("", "bad_input"),
            ("  \n", "bad_input"),
            ("not json", "bad_input"),
            (r#"{"moved_to": "x"}"#, "unknown_kind"),
        ];
        for (answer, code) in answers {
            let r = w.app.issue_moved("web", 1, answer).await.unwrap_err();
            assert_eq!(r.code, code, "{answer:?}: {r}");
        }
        assert_eq!(shown(&w).await, waits, "{code}: nothing changed here");

        w.app.issue_ready("web", 1).await.unwrap();
        assert_eq!(w.app.issue_show("web", 1).await.unwrap()["status"], json!("ready"), "{code}: taken back up");
    }
    assert_eq!(other.app.issue_list(None, true).await.unwrap(), json!([]), "nothing was filed there");
    assert_eq!(none.app.issue_list(None, true).await.unwrap(), json!([]), "nothing was filed there");
}

#[tokio::test]
async fn what_is_not_a_move_is_refused_there_and_an_answer_for_another_issue_here() {
    let (w, there) = (World::new(), World::new());
    issue(&w, false).await;
    w.app.issue_add("web", "Another", "body", false, &[]).await.unwrap();
    there.checkout_of(&w, "web").await;
    let refused = r#"{"error": {"code": "closed", "message": "web#1 is closed"}}"#;
    for (input, code) in
        [("", "bad_input"), ("[]", "bad_input"), (r#"{"from": "x"}"#, "unknown_kind"), (refused, "bad_move")]
    {
        let r = there.app.issue_take(input).await.unwrap_err();
        assert_eq!(r.code, code, "{input:?}: {r}");
    }
    assert_eq!(there.app.issue_list(None, true).await.unwrap(), json!([]), "nothing was filed there");

    let moved = w.app.issue_move("web", 2).await.unwrap();
    // Move's answer of another kind, of another version (another host's
    // factorium), and with a field it has not: refused, filing nothing.
    let with = |key: &str, value: Value| {
        let mut m = moved.clone();
        m[key] = value;
        m.to_string()
    };
    let cases = [
        (with("kind", json!("factorium.taken")), "unknown_kind", "factorium.taken"),
        (with("version", json!(2)), "unknown_version", "2"),
        (with("priority", json!("high")), "unknown_field", "priority"),
    ];
    for (input, code, said) in cases {
        let r = there.app.issue_take(&input).await.unwrap_err();
        assert!(r.code == code && r.message.contains(said), "{code}, {said:?}: {r}");
    }
    assert_eq!(there.app.issue_list(None, true).await.unwrap(), json!([]), "nothing was filed there");

    let taken = there.app.issue_take(&moved.to_string()).await.unwrap();
    let mut newer = taken.clone();
    newer["version"] = json!(2);
    let r = w.app.issue_moved("web", 2, &newer.to_string()).await.unwrap_err();
    assert_eq!(r.code, "unknown_version", "take's answer of another version: {r}");
    let r = w.app.issue_moved("web", 1, &taken.to_string()).await.unwrap_err();
    assert_eq!(r.code, "other_issue", "{r}");
    assert_eq!(w.app.issue_show("web", 1).await.unwrap()["status"], json!("ready"), "web#1 is left as it was");
}

#[tokio::test]
async fn a_move_run_again_files_it_there_once_and_as_it_was() {
    let (w, there) = (World::new(), World::new());
    issue(&w, true).await;
    let tree = worktree(&worker(&w.app).await);
    w.commit(&tree, "done.txt", "committed here");
    there.checkout_of(&w, "web").await;

    // Take's answer is lost on its way back: nothing closes it here.
    let first = w.app.issue_move("web", 1).await.unwrap();
    let taken = there.app.issue_take(&first.to_string()).await.unwrap();
    assert_eq!(w.app.issue_show("web", 1).await.unwrap()["status"], json!("waiting_for_human"));

    // Take run again on the same move; then the whole pipe again.
    let again = there.app.issue_take(&first.to_string()).await.unwrap();
    assert_eq!(again["number"], taken["number"], "{again:#}");
    let [moved, taken, closed] = pipe(&w, &there, 1).await;
    let moved = moved.unwrap();
    assert_eq!(moved["commit"], first["commit"], "the same work, pushed again");
    assert_eq!(moved["waited"], json!(null), "waiting for the move is not waiting for a person");
    let taken = taken.unwrap();
    assert_eq!(taken["number"], json!(1));
    closed.unwrap();
    assert_eq!(w.app.issue_moved("web", 1, &taken.to_string()).await.unwrap_err().code, "closed", "moved once");

    let filed = there.app.issue_list(None, true).await.unwrap();
    assert_eq!(filed.as_array().map(Vec::len), Some(1), "filed there once: {filed:#}");
    assert_eq!(there.app.issue_show("web", 1).await.unwrap()["status"], json!("ready"), "it arrives ready");
    assert_eq!(w.app.issue_show("web", 1).await.unwrap()["status"], json!("closed"));
}

#[tokio::test]
async fn origins_that_name_one_repo_in_other_forms_are_one_and_others_are_not() {
    // Here's origin as stored, the `insteadOf` this host's ~/.gitconfig
    // rewrites it with, and there's: no issue is worked, so nothing is
    // pushed and no URL is reached.
    let rewrite = "[url \"ssh://git@example.com/\"]\n\tinsteadOf = https://example.com/\n";
    let cases = [
        ("https://example.com/felix/web.git", Some(rewrite), "https://example.com/felix/web.git", None),
        ("git@example.com:felix/web", None, "https://example.com/felix/web/", None),
        ("ssh://git@Example.com/felix/web.git", None, "git@example.com:felix/web.git", None),
        // A local path whose colon comes after a slash is no scp-like `host:path`.
        ("/srv/a:b/web.git", None, "file:///srv/a:b/web.git", None),
        ("https://example.com/felix/web.git", None, "https://example.org/felix/web.git", Some("other_origin")),
        ("https://example.com/felix/web.git", Some(rewrite), "https://example.com/ann/web.git", Some("other_origin")),
    ];
    for (ours, config, theirs, refused) in cases {
        let (w, there) = (World::new(), World::new());
        issue(&w, false).await;
        there.checkout_of(&w, "web").await;
        w.git(&w.dir.join("repos").join("web"), &["remote", "set-url", "origin", ours]).unwrap();
        there.git(&there.dir.join("repos").join("web"), &["remote", "set-url", "origin", theirs]).unwrap();
        if let Some(config) = config {
            let mut file = std::fs::OpenOptions::new().append(true).open(w.host.home().join(".gitconfig")).unwrap();
            std::io::Write::write_all(&mut file, config.as_bytes()).unwrap();
        }
        let [_, taken, _] = pipe(&w, &there, 1).await;
        match refused {
            None => {
                assert_eq!(taken.unwrap()["moved_to"], json!(format!("{} web#1", here().unwrap())), "{ours} = {theirs}")
            }
            Some(code) => assert_eq!(taken.unwrap_err().code, code, "{ours} ≠ {theirs}"),
        }
    }
}

#[tokio::test]
async fn an_issue_that_waits_for_a_person_here_waits_for_one_there_and_a_ready_one_arrives_ready() {
    let (w, there) = (World::new(), World::new());
    issue(&w, false).await;
    w.app.issue_add("web", "Ready to go", "body", false, &[]).await.unwrap();
    w.app.issue_wait_for_human("web", 1, "slimfit found it too big: split it?").await.unwrap();
    there.checkout_of(&w, "web").await;

    pipe(&w, &there, 1).await[2].as_ref().unwrap();
    let filed = there.app.issue_show("web", 1).await.unwrap();
    assert_eq!(filed["status"], json!("waiting_for_human"), "{filed:#}");
    let why = format!("it waited for a person at `{} web#1`: slimfit found it too big: split it?", here().unwrap());
    assert_eq!(filed["reason"], json!(why), "{filed:#}");
    let asks = there.app.doctor().await.unwrap()["asks"].clone();
    assert_eq!(asks[0]["issue"], json!("web#1"), "{asks:#}");
    assert_eq!(asks[0]["why"], json!(why), "{asks:#}");

    pipe(&w, &there, 2).await[2].as_ref().unwrap();
    assert_eq!(there.app.issue_show("web", 2).await.unwrap()["status"], json!("ready"));

    // Added waiting, with no why: there it names where it waited.
    w.app.issue_add("web", "Ship it?", "body", true, &[]).await.unwrap();
    pipe(&w, &there, 3).await[2].as_ref().unwrap();
    let filed = there.app.issue_show("web", 3).await.unwrap();
    assert_eq!(filed["status"], json!("waiting_for_human"), "{filed:#}");
    assert_eq!(filed["reason"], json!(format!("it waited for a person at `{} web#3`", here().unwrap())), "{filed:#}");
}

#[test]
fn a_move_that_stops_part_way_says_where_and_what_it_had_done() {
    let said = issue::move_stopped("`git push` failed: locked", "web#1", &[]);
    assert_eq!(said, "`git push` failed: locked. The move stopped there, web#1 open here; done: nothing");
    let done = ["its worker ended".to_string(), "its work pushed".to_string()];
    let said = issue::move_stopped("`git push` failed", "web#2", &done);
    assert_eq!(
        said,
        "`git push` failed. The move stopped there, web#2 open here; done: its worker ended; its work pushed"
    );
}
