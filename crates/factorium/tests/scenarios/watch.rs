//! The watch: its session, its look, episodes and rounds, its report, and
//! what it does with its commands.

use factorium::host::Clock;
use factorium_harness::RULES;
use factorium_host::fork::Alone as _;
use serde_json::json;

use crate::fixture::{BackendCall, CLAUDE, World, id, worker};

/// A checkout, a kit, a worker that escalated, and the watch's session up.
async fn escalated(w: &World) -> serde_json::Value {
    let wk = escalated_alone(w).await;
    w.watch_session(false);
    wk
}

/// A checkout, a kit, a worker that escalated; the watch's terminal opened.
async fn escalated_alone(w: &World) -> serde_json::Value {
    let wk = w.working(CLAUDE, "t").await;
    escalate(w, &wk, "which API version?").await;
    wk
}

/// Worker `wk` escalates `why` from a turn of its session, whose file
/// records it, as a session's own command does.
async fn escalate(w: &World, wk: &serde_json::Value, why: &str) {
    w.claude_session(wk["worktree"].as_str().unwrap(), false, (w.app_now() / 1000) as u64);
    w.app.worker_escalate(id(wk), why).await.unwrap();
}

#[tokio::test]
async fn no_round_is_typed_before_the_watch_s_session_is_up_and_idle() {
    let w = World::new();
    escalated_alone(&w).await;
    w.advance(5);
    assert_eq!(w.tick().await.watch.unwrap()["round"], json!(null), "its session is not up yet");
    w.watch_session(true);
    w.advance(5);
    assert_eq!(w.tick().await.watch.unwrap()["round"], json!(null), "its turn is open");
    assert!(w.terminal(&watch_terminal(&w)).sent.is_empty());
    w.watch_session(false);
    w.advance(5);
    assert_eq!(w.tick().await.watch.unwrap()["round"]["n"], 1);
}

fn watch_terminal(w: &World) -> String {
    let t = w.host.programs.backend.terminals.lock().unwrap();
    t.iter().find(|(_, t)| t.title == "factorium watch").map(|(h, _)| h.clone()).expect("the watch's terminal")
}

#[tokio::test]
async fn an_escalation_becomes_an_episode_and_one_round_sent_to_the_watch() {
    let w = World::new();
    let wk = escalated(&w).await;
    w.advance(5);
    let t = w.tick().await;
    assert_eq!(t.watch.as_ref().unwrap()["round"]["n"], 1);
    let term = w.terminal(&watch_terminal(&w));
    assert!(
        term.line.contains(&*w.data().watch_brief().to_string_lossy()),
        "the watch is handed its brief: {}",
        term.line
    );
    assert!(term.line.contains("FACTORIUM_WATCH"));
    let round = term.sent.last().unwrap();
    assert!(round.contains("round 1") && round.contains("which API version?"), "{round}");

    let next = w.app.watch_next().await.unwrap();
    assert!(next["episode"]["what"].as_str().unwrap().contains(wk["worker"].as_str().unwrap()));

    // The episode stands, but it already had its round.
    w.app.watch_report("Answered: v2.", None).await.unwrap();
    w.advance(5);
    w.tick().await;
    assert_eq!(w.app.watch_next().await.unwrap()["round"], json!(null));
    assert_eq!(w.terminal(&watch_terminal(&w)).sent.len(), 1);

    // Sent back to work, the worker's episode closes.
    w.app.watch_restart(id(&wk), "Use v2.", false).await.unwrap();
    assert_eq!(worker(&w.app).await["status"], "working");
    assert!(w.terminal(wk["terminal"].as_str().unwrap()).sent.last().unwrap().contains("Use v2."));
    w.advance(5);
    w.tick().await;
    assert_eq!(w.app.watch_next().await.unwrap()["episodes"], json!({}));
}

#[tokio::test]
async fn a_report_ends_only_a_running_round_and_its_owner_part_reaches_doctor_once() {
    let w = World::new();
    crate::fixture::refused(w.app.watch_report("nothing", None).await, "no_round");
    escalated(&w).await;
    w.advance(5);
    w.tick().await;
    crate::fixture::refused(w.app.watch_report(" ", None).await, "no_text");
    w.app.watch_report("The account ran out.", Some("buy more Codex credit")).await.unwrap();
    assert_eq!(w.app.doctor().await.unwrap()["human"], json!(["buy more Codex credit"]));
    assert_eq!(w.app.doctor().await.unwrap()["human"], json!([]), "seen once");
}

#[tokio::test]
async fn a_round_past_its_bound_ends_and_the_next_episode_gets_one() {
    let w = World::new();
    escalated(&w).await;
    w.advance(5);
    w.tick().await;
    w.app.issue_add("web", "u", "body", false, &[]).await.unwrap();
    w.tick().await;
    let second = w.worker_on("web", 2).await;
    escalate(&w, &second, "stuck too").await;
    w.advance(5);
    w.tick().await;
    assert_eq!(w.app.watch_next().await.unwrap()["round"]["n"], 1, "one round at a time");
    w.advance(61);
    w.tick().await;
    let next = w.app.watch_next().await.unwrap();
    assert_eq!(next["round"]["n"], 2);
    assert!(next["episode"]["what"].as_str().unwrap().contains("stuck too"));
}

#[tokio::test]
async fn restarting_a_worker_whose_session_is_gone_starts_its_issue_again() {
    let w = World::new();
    let wk = w.working(CLAUDE, "t").await;
    w.kill_terminal(wk["terminal"].as_str().unwrap());
    w.tick().await;
    assert!(!crate::fixture::closed(&w.app, wk["terminal"].as_str().unwrap()).await, "its tab stays until closed");
    let r = w.app.watch_restart(id(&wk), "go on", false).await.unwrap();
    assert_eq!(r["ended"], true);
    assert!(crate::fixture::closed(&w.app, wk["terminal"].as_str().unwrap()).await);
    let again = w.tick().await.started.unwrap();
    assert_eq!(again["issue"], "web#1");
    assert_ne!(again["worker"], wk["worker"]);
}

/// One read answers whether a worker is live: a worker's own command and
/// the watch's refuse an ended worker alike, and keep nothing on its issue.
#[tokio::test]
async fn an_ended_worker_is_refused_alike_by_its_own_commands_and_the_watch_s() {
    let w = World::new();
    let wk = w.working(CLAUDE, "t").await;
    w.kill_terminal(wk["terminal"].as_str().unwrap());
    assert_eq!(w.app.watch_restart(id(&wk), "go on", false).await.unwrap()["ended"], true);
    let kept = w.comments("web", 1).await.len();
    let refused = crate::fixture::refused;
    refused(w.app.worker_done(id(&wk), None).await, "ended");
    refused(w.app.watch_restart(id(&wk), "go on", false).await, "ended");
    refused(w.app.watch_tell(id(&wk), "hello", false).await, "ended");
    assert_eq!(w.comments("web", 1).await.len(), kept, "nothing is kept for an ended worker");
}

#[tokio::test]
async fn a_new_watch_session_gets_the_round_that_is_running() {
    let w = World::new();
    escalated(&w).await;
    w.advance(5);
    w.tick().await;
    let first = watch_terminal(&w);
    assert_eq!(w.terminal(&first).sent.len(), 1);
    w.kill_terminal(&first);
    w.advance(5);
    let t = w.tick().await.watch.unwrap();
    let second = t["watch"].as_str().unwrap().to_string();
    assert_ne!(second, first, "a new session");
    assert_eq!(t["round"]["n"], 1, "the same round");
    let sent = w.terminal(&second).sent;
    assert!(sent.len() == 1 && sent[0].contains("round 1"), "{sent:?}");
    w.advance(5);
    w.tick().await;
    assert_eq!(w.terminal(&second).sent.len(), 1, "once per session");
}

#[tokio::test]
async fn while_the_backend_gives_no_answer_the_watch_ends_no_worker_and_starts_no_second_session() {
    let w = World::new();
    let wk = escalated(&w).await;
    w.advance(5);
    w.tick().await;
    *w.host.programs.backend.down.lock().unwrap() = Some("factorium-rex: rex server unreachable".into());
    crate::fixture::refused(w.app.watch_restart(id(&wk), "go on", false).await, "backend");
    w.advance(5);
    w.tick().await;
    *w.host.programs.backend.down.lock().unwrap() = None;
    let sessions =
        w.host.programs.backend.terminals.lock().unwrap().values().filter(|t| t.title == "factorium watch").count();
    assert_eq!(sessions, 1, "its session may yet run");
    assert_eq!(worker(&w.app).await["status"], "waiting", "the worker is not ended");
}

#[tokio::test]
async fn the_worker_and_the_watch_start_alike_each_as_its_role() {
    let w = World::on("other.db");
    w.host.programs.stablehand.lock().unwrap().portable("team", "claude-code", "sk-ant-very-secret");
    let wk = escalated_alone(&w).await;
    let db = w.db.to_string_lossy().into_owned();
    let bin = std::env::current_exe().unwrap().parent().unwrap().to_string_lossy().into_owned();
    let worker = w.terminal(wk["terminal"].as_str().unwrap()).line;
    let watch = w.terminal(&watch_terminal(&w)).line;
    assert_eq!(wk["account"], "team");
    for (role, line) in [("worker", &worker), ("watch", &watch)] {
        assert!(line.contains(&format!("FACTORIUM_DB='{db}'")), "{role}: the app's database: {line}");
        assert!(line.contains(&format!("PATH='{bin}:")) || line.contains(&format!("PATH={bin}:")), "{role}: {line}");
        assert!(line.contains(" guard claude-code"), "{role}: guarded: {line}");
        assert!(!line.contains("sk-ant-very-secret"), "{role}: {line}");
        // What the shell does with the line's start: read the secret, remove the file.
        let parts: Vec<&str> = line.splitn(3, " && ").collect();
        let file = parts[0].strip_prefix(". ").unwrap().trim_matches('\'').to_string();
        let shell = format!("{} && {} && printenv CLAUDE_CODE_OAUTH_TOKEN", parts[0], parts[1]);
        let out = std::process::Command::new("sh").args(["-c", &shell]).output_alone().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "sk-ant-very-secret", "{role}");
        assert!(!std::path::Path::new(&file).exists(), "{role}");
    }
    // Each is named as its role, and only as its role.
    assert!(worker.contains("FACTORIUM_WORKER=") && !worker.contains("FACTORIUM_WATCH="), "{worker}");
    assert!(watch.contains("FACTORIUM_WATCH=") && !watch.contains("FACTORIUM_WORKER="), "{watch}");
    let rules = std::fs::read_to_string(w.data().watch().join(RULES)).unwrap();
    assert!(rules.contains(&format!("The database is {db}.")), "{rules}");
    let rules = std::fs::read_to_string(w.data().worker_role().join(RULES)).unwrap();
    assert!(rules.contains("You are a factorium worker"), "{rules}");
}

/// `workers` answers where the watch's sessions run, for a reader of session
/// records to know them by: with no watch started, and the same once one is.
#[tokio::test]
async fn workers_answers_the_directory_the_watch_s_sessions_run_in() {
    let w = World::new();
    let before = w.app.workers(true).await.unwrap()["watch"].take();
    assert!(w.host.programs.backend.terminals.lock().unwrap().is_empty(), "no watch runs");
    w.kit().await;
    w.tick().await;
    let started = w.terminal(&watch_terminal(&w));
    assert!(started.worktree.is_absolute());
    assert_eq!(before, json!({ "dir": started.worktree }));
    assert_eq!(w.app.workers(false).await.unwrap()["watch"], before);
}

#[tokio::test]
async fn the_watch_looks_once_every_look_every() {
    let w = World::new();
    assert!(w.tick().await.watch.is_some(), "the first tick looks");
    assert!(w.tick().await.watch.is_none());
    w.advance(4);
    assert!(w.tick().await.watch.is_none(), "4 of 5 minutes");
    w.advance(1);
    assert!(w.tick().await.watch.is_some());
}

#[tokio::test]
async fn a_watch_whose_rules_cannot_be_written_is_refused_io_and_no_terminal_opens() {
    let w = World::new();
    w.kit().await;
    // Its home a repository already; where its rules go, a directory stands.
    std::fs::create_dir_all(w.data().watch().join(".git")).unwrap();
    std::fs::create_dir_all(w.data().watch().join(RULES).join("in-the-way")).unwrap();
    let r = w.app.tick().await.expect_err("the look fails");
    assert_eq!(r.code, "io", "{r}");
    assert!(w.host.programs.backend.terminals.lock().unwrap().is_empty(), "no session without its rules");
}

/// A session file's stamp after any tell a scenario sends.
pub(crate) const NEXT_CENTURY: &str = "2100-01-01T00:00:00.000Z";

#[tokio::test]
async fn a_tell_the_backend_saw_no_turn_for_is_submitted_when_claude_code_s_session_took_it() {
    let w = World::new();
    let wk = w.working(CLAUDE, "t").await;
    let (handle, cwd) = (wk["terminal"].as_str().unwrap(), wk["worktree"].as_str().unwrap());
    w.set_busy(handle, true, true);
    let line = |kind: &str, at: &str, body: serde_json::Value| {
        let mut l = json!({ "type": kind, "timestamp": at, "cwd": cwd, "isSidechain": false });
        l.as_object_mut().unwrap().extend(body.as_object().unwrap().clone());
        l.to_string()
    };
    let said = "factorium (the watch): look at the FIFO";
    // Queued behind a turn whose tools still answer: no prompt of its own yet.
    let queued = [
        line("queue-operation", NEXT_CENTURY, json!({ "operation": "enqueue", "content": said })),
        line(
            "user",
            NEXT_CENTURY,
            json!({ "message": { "role": "user", "content": [{ "type": "tool_result", "content": said }] } }),
        ),
    ];
    let file = w.claude_project("web-1-1").join("session.jsonl");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    // Written now by the world's clock, as the session would be.
    let now = std::time::UNIX_EPOCH + std::time::Duration::from_millis(w.app_now() as u64);
    let write = |file: &std::path::Path, text: &str| {
        std::fs::write(file, text).unwrap();
        std::fs::File::options().write(true).open(file).unwrap().set_modified(now).unwrap();
    };
    write(&file, &queued.join("\n"));
    assert_eq!(w.app.watch_tell(id(&wk), "look at the FIFO", false).await.unwrap()["delivery"], "queued");

    // The same words taken long before this tell are not this tell.
    let long_ago = line("user", "2000-01-01T00:00:00.000Z", json!({ "message": { "role": "user", "content": said } }));
    write(&file, &format!("{}\n{long_ago}\n", queued.join("\n")));
    assert_eq!(w.app.watch_tell(id(&wk), "look at the FIFO", false).await.unwrap()["delivery"], "queued");

    // Taken as its prompt: the session's own file says so where the backend saw nothing.
    let took = line("user", NEXT_CENTURY, json!({ "message": { "role": "user", "content": said } }));
    write(&file, &format!("{}\n{took}\n", queued.join("\n")));
    assert_eq!(w.app.watch_tell(id(&wk), "look at the FIFO", true).await.unwrap()["delivery"], "submitted");
}

/// factorium#64's worker on 2026-11-18: its red was taken as its prompt
/// 9.1s after it was typed, as the backend's delivery ended, and written to
/// its session file just after factorium read it.
#[tokio::test]
async fn a_tell_its_session_takes_just_after_the_delivery_is_submitted_and_one_never_taken_is_missed() {
    for takes in [true, false] {
        let w = World::new();
        w.checkout("web").await;
        w.kit().await;
        w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
        w.tick().await;
        let wk = worker(&w.app).await;
        let handle = wk["terminal"].as_str().unwrap();
        // Idle, and the backend sees no turn start.
        w.set_busy(handle, false, true);
        let before = w.app_now();
        let run = w.run_of(handle);
        w.clock.on_wait(move |clock, until| {
            assert_eq!(clock.asleep(), 1);
            if takes {
                // The row lands during the first wait, after the delivery.
                run.took("factorium (the watch): look at the FIFO", (before / 1000) as u64);
                clock.advance(until - clock.now());
            } else if clock.now() == before {
                // Pass several polls at once, leaving just one millisecond of grace.
                clock.advance(9_999);
            } else {
                clock.advance(until - clock.now());
            }
        });
        let delivery = w.app.watch_tell(id(&wk), "look at the FIFO", false).await.unwrap()["delivery"].clone();
        let status = worker(&w.app).await["status"].clone();
        if takes {
            assert_eq!(w.app_now() - before, 1000);
            assert_eq!((delivery, status), (json!("submitted"), json!("working")), "read again once written");
        } else {
            assert_eq!(w.app_now() - before, 10_000);
            assert_eq!((delivery, status), (json!("missed"), json!("waiting")), "the grace, whatever the backend");
        }
    }
}

/// A worker that ends while a tell to it is being typed (its issue closed by
/// another run): the tell it missed sends it to no one, and is answered.
#[tokio::test]
async fn a_tell_missed_by_a_worker_that_ended_meanwhile_is_answered_missed() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
    w.tick().await;
    let wk = worker(&w.app).await;
    w.set_busy(wk["terminal"].as_str().unwrap(), false, true);
    let (db, host) = (w.db.clone(), std::sync::Arc::downgrade(&w.host));
    w.clock.on_wait(move |clock, _| {
        let closed = crate::fixture::another(&db, &host.upgrade().unwrap(), |app| async move {
            app.issue_close("web", 1, "done").await
        });
        closed.unwrap().unwrap();
        clock.advance(10_000);
    });
    let told = w.app.watch_tell(id(&wk), "look at the FIFO", false).await.unwrap();
    assert_eq!((told["delivery"].clone(), w.workers().await.len()), (json!("missed"), 0), "{told}");
}

/// factorium#170: guild#17's worker on 2026-11-21 read a comment typed
/// while its turn ran: Claude Code wrote it only as a `queue-operation` and a
/// `queued_command` attachment of that turn, in the session file of the
/// directory it started in, and the turn ended before factorium looked. It
/// was taken; words another prompt took instead were not.
#[tokio::test]
async fn a_tell_claude_code_takes_into_its_running_turn_is_submitted_and_one_another_prompt_took_is_missed() {
    for taken in [true, false] {
        let w = World::new();
        w.app.settings_set_given(Some("backend"), Some("factorium-orca")).await.unwrap();
        w.checkout("web").await;
        w.kit().await;
        w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
        w.tick().await;
        let wk = worker(&w.app).await;
        let (handle, cwd) = (wk["terminal"].as_str().unwrap(), wk["worktree"].as_str().unwrap());
        // The turn it was typed into has ended, and the backend saw no turn start.
        w.set_busy(handle, false, true);
        let said = "factorium (the watch): look at the FIFO";
        let took = if taken { said } else { "factorium (the watch): something else" };
        let role = w.data().worker_role().to_string_lossy().into_owned();
        let line = |kind: &str, body: serde_json::Value| {
            let mut l = json!({ "type": kind, "timestamp": NEXT_CENTURY, "cwd": role, "isSidechain": false });
            l.as_object_mut().unwrap().extend(body.as_object().unwrap().clone());
            l.to_string()
        };
        let lines = [
            line(
                "attachment",
                json!({ "attachment": { "type": "environment", "additionalWorkingDirectories": [cwd] } }),
            ),
            line("queue-operation", json!({ "operation": "enqueue", "content": took })),
            line("queue-operation", json!({ "operation": "remove", "content": took, "reason": "absorbed_mid_turn" })),
            line(
                "attachment",
                json!({ "attachment": { "type": "queued_command", "prompt": took, "commandMode": "prompt" } }),
            ),
            line("assistant", json!({ "message": { "role": "assistant", "stop_reason": "end_turn" } })),
        ];
        let file = w.claude_project("web-1-1").join("session.jsonl");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, lines.join("\n") + "\n").unwrap();
        let now = std::time::UNIX_EPOCH + std::time::Duration::from_millis(w.app_now() as u64);
        std::fs::File::options().write(true).open(&file).unwrap().set_modified(now).unwrap();
        w.pass_waits();
        let delivery = w.app.watch_tell(id(&wk), "look at the FIFO", false).await.unwrap()["delivery"].clone();
        let status = worker(&w.app).await["status"].clone();
        if taken {
            assert_eq!((delivery, status), (json!("submitted"), json!("working")), "taken into its turn");
        } else {
            assert_eq!((delivery, status), (json!("missed"), json!("waiting")), "another prompt took the keys");
        }
    }
}

#[tokio::test]
async fn an_escalation_makes_the_look_due_on_the_next_tick() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
    w.app.issue_add("web", "u", "body", false, &[]).await.unwrap();
    w.tick().await;
    w.tick().await;
    w.watch_session(false);
    w.advance(5);
    assert!(w.tick().await.watch.is_some(), "a timed look");
    let workers = w.workers().await;
    assert_eq!(workers.len(), 2);

    // Right after the look, well inside look_every, both escalate.
    w.advance(1);
    for wk in &workers {
        escalate(&w, wk, &format!("stuck on {}", wk["number"])).await;
    }
    let now = w.app_now();
    let looked = w.tick().await.watch.expect("the escalations make the look due");
    assert_eq!(looked["episodes"], 2, "{looked}");
    let next = w.app.watch_next().await.unwrap();
    for e in next["episodes"].as_object().unwrap().values() {
        assert_eq!(e["opened_at"], now, "opened at this tick's look: {e}");
    }
    assert_eq!(next["round"]["n"], 1, "one round; the other episode queues");
    assert!(w.tick().await.watch.is_none(), "two waits, one look");

    // While the round runs, a third wait still makes the look due; its episode queues.
    w.app.issue_add("web", "v", "body", false, &[]).await.unwrap();
    w.advance(1);
    w.tick().await;
    let third = w.worker_on("web", 3).await;
    w.advance(1);
    escalate(&w, &third, "stuck on 3").await;
    let looked = w.tick().await.watch.expect("the third escalation makes the look due");
    assert_eq!(looked["episodes"], 3, "{looked}");
    assert_eq!(looked["round"]["n"], 1, "the running round goes on");
}

/// factorium#94: the watch started at 00:45 on one binary's rules parked
/// an issue at 17:04 by rules v0.1.20 had already changed. A watch briefed
/// with other rules than the running binary's is given this binary's before
/// its next round — between rounds, never in one.
#[tokio::test]
async fn a_watch_briefed_with_older_rules_gets_the_running_binary_s_before_its_next_round() {
    let w = World::new();
    escalated(&w).await;
    w.advance(5);
    w.tick().await;
    let first = watch_terminal(&w);
    assert_eq!(w.terminal(&first).sent.len(), 1, "round 1");
    // As an older binary briefed it: no rules recorded (or other ones).
    w.watch_started_as_an_older_binary_wrote_it();
    std::fs::write(w.data().watch_brief(), "the old rules").unwrap();

    // Mid-round, the session stays.
    w.advance(5);
    w.tick().await;
    assert!(w.terminal(&first).alive, "never restarted mid-round");
    assert_eq!(w.app.watch_next().await.unwrap()["round"]["n"], 1);

    // The round ends; another episode waits for the next.
    w.app.watch_report("Answered.", None).await.unwrap();
    w.app.issue_add("web", "u", "body", false, &[]).await.unwrap();
    w.tick().await;
    let second = w.worker_on("web", 2).await;
    w.advance(1);
    escalate(&w, &second, "stuck too").await;
    w.tick().await;
    let now = live_watch(&w);
    assert_ne!(now, first, "a fresh session, between rounds");
    assert!(crate::fixture::closed(&w.app, &first).await, "the old one is closed");
    let brief = std::fs::read_to_string(w.data().watch_brief()).unwrap();
    assert_eq!(brief, std::fs::read_to_string(w.data().watch().join(RULES)).unwrap());
    assert!(brief.contains(&format!("The database is {}.", w.db.to_string_lossy())), "this binary's rules: {brief}");
    assert!(w.terminal(&now).line.contains(&*w.data().watch_brief().to_string_lossy()), "handed its brief");

    // Its next round goes to the fresh session, which is not restarted again.
    w.watch_session(false);
    w.advance(5);
    w.tick().await;
    let sent = w.terminal(&now).sent;
    assert!(sent.len() == 1 && sent[0].contains("round 2") && sent[0].contains("stuck too"), "{sent:?}");
    w.app.watch_report("Answered too.", None).await.unwrap();
    w.advance(5);
    w.tick().await;
    assert_eq!(live_watch(&w), now, "the same rules: the same session");
}

/// The watch's terminal that runs: a closed one stays in the fake backend.
fn live_watch(w: &World) -> String {
    let t = w.host.programs.backend.terminals.lock().unwrap();
    let live: Vec<&String> =
        t.iter().filter(|(_, t)| t.title == "factorium watch" && t.alive).map(|(h, _)| h).collect();
    assert_eq!(live.len(), 1, "one watch session runs");
    live[0].clone()
}

/// factorium#268, rollmind#8 on 2026-11-23: the watch's tell answered a
/// waiting worker, which went back to work; it stayed waiting, and its
/// `done` was refused for hours.
#[tokio::test]
async fn a_waiting_worker_the_watch_s_tell_reaches_works_again_and_its_done_lands() {
    let w = World::new();
    let wk = escalated(&w).await;
    w.advance(5);
    w.tick().await;
    w.app.watch_report("Answered: v2.", None).await.unwrap();
    let told = w.app.watch_tell(id(&wk), "Use v2.", false).await.unwrap();
    assert_eq!(told["delivery"], "submitted");
    assert_eq!(worker(&w.app).await["status"], "working", "it read the watch's word");
    w.commit(&crate::fixture::worktree(&wk), "v2.txt", "v2\n");
    w.app.worker_done(id(&wk), None).await.unwrap();
    assert_eq!(w.tick().await.landed[0]["landed"], "web#1");
}

/// Past `rounds_max` rounds on one finding, no round starts; doctor shows
/// it unresolved, with the last report.
#[tokio::test]
async fn past_its_rounds_a_finding_gets_none_more_and_doctor_shows_it_unresolved() {
    let w = World::new();
    let wk = escalated(&w).await;
    for n in 1..=3 {
        if n > 1 {
            // The round's action did not end what it found: `round_again` after the report.
            w.advance(25);
            w.tick().await;
            assert_eq!(w.app.watch_next().await.unwrap()["round"], json!(null), "not before round_again");
        }
        w.advance(if n > 1 { 5 } else { 30 });
        w.tick().await;
        assert_eq!(w.app.watch_next().await.unwrap()["round"]["n"], n);
        if n > 1 {
            let round = w.terminal(&watch_terminal(&w)).sent.last().unwrap().clone();
            let last = format!("try {}", n - 1);
            assert!(
                round.contains(&format!("round {n}")) && round.contains(&last) && round.contains("still there"),
                "{round}"
            );
        }
        assert_eq!(w.app.doctor().await.unwrap()["unresolved"], json!([]), "rounds left");
        w.app.watch_report(&format!("try {n}"), None).await.unwrap();
    }
    w.advance(30);
    w.tick().await;
    w.advance(60);
    w.tick().await;
    assert_eq!(w.app.watch_next().await.unwrap()["round"], json!(null), "its rounds are spent");
    let unresolved = w.app.doctor().await.unwrap()["unresolved"].clone();
    let key = format!("worker:{}", id(&wk));
    assert_eq!(unresolved, json!([{ "key": key, "what": unresolved[0]["what"], "rounds": 3, "last_report": "try 3" }]));
}

/// Sent back to work, a waiting worker is working before its line is
/// typed: one that acts on the line at once, running done, is working when
/// it does.
#[tokio::test]
async fn a_restarted_worker_is_set_working_before_its_line_is_typed() {
    let w = World::new();
    let wk = escalated(&w).await;
    let (db, seen) = (w.db.clone(), std::sync::Arc::new(std::sync::Mutex::new(Vec::new())));
    let typed = seen.clone();
    w.host.programs.backend.on(BackendCall::Send, move |text: &str| {
        if text.contains("Use v2.") {
            let sql = "SELECT count(*) FROM events WHERE kind = 'WorkerResumed'";
            let resumed: i64 = rusqlite::Connection::open(&db).unwrap().query_row(sql, [], |r| r.get(0)).unwrap();
            typed.lock().unwrap().push(resumed);
        }
    });
    let r = w.app.watch_restart(id(&wk), "Use v2.", false).await.unwrap();
    assert_eq!(r["resumed"], true, "{r}");
    assert_eq!(*seen.lock().unwrap(), vec![1], "set working before its line is typed, once");
    assert_eq!(worker(&w.app).await["status"], "working");
}

/// A line sending a waiting worker back that is not typed leaves it
/// waiting for the watch: set working and told go together, or neither.
#[tokio::test]
async fn a_restart_whose_line_is_not_typed_leaves_its_worker_waiting() {
    let w = World::new();
    let wk = escalated(&w).await;
    w.host.programs.fault("send-refused", true);
    assert!(w.app.watch_restart(id(&wk), "Use v2.", false).await.is_err());
    assert_eq!(worker(&w.app).await["status"], "waiting");
}

/// A waiting worker that runs done is refused, told what to do, and the
/// watch's next look has it as an episode of its own, rounded at once
/// though its waiting episode had its round just now.
#[tokio::test]
async fn a_waiting_worker_s_done_is_refused_and_the_watch_s_next_look_rounds_it() {
    let w = World::new();
    let wk = escalated(&w).await;
    w.advance(5);
    w.tick().await;
    w.app.watch_report("Answered: v2.", None).await.unwrap();
    w.advance(1);

    let refused = w.app.worker_done(id(&wk), None).await.unwrap_err();
    assert_eq!(refused.code, "waiting");
    for says in ["you wait for the watch", "stop here", "run done again", "factorium worker escalate"] {
        assert!(refused.message.contains(says), "the refusal names what to do ({says}): {}", refused.message);
    }
    w.advance(1);
    w.tick().await;
    let next = w.app.watch_next().await.unwrap();
    assert_eq!(next["round"]["n"], 2, "a round now, not `round_again` after the last: {next}");
    assert_eq!(next["round"]["episode"], format!("worker:{}:done", wk["worker"].as_str().unwrap()));
    assert!(next["episode"]["what"].as_str().unwrap().contains("ran `factorium worker done` while it waited"));

    // Sent back to work, its episode closes at the next timed look.
    w.app.watch_restart(id(&wk), "Run done.", false).await.unwrap();
    w.advance(5);
    w.tick().await;
    assert_eq!(w.app.watch_next().await.unwrap()["episodes"], json!({}));
}

/// An episode follows its finding's word: quiet, it starts no round; loud, it is due one at the
/// next look; hushed before that round could start, it is due none.
#[test]
fn an_episode_whose_finding_turns_loud_is_due_its_round_at_the_next_look() {
    use factorium_domain::watch::{Found, Look, LookNow, Watch, Watches};
    use factum::{Aggregate, By, Command, Instant};
    let look = |s: &mut Watch, at: i64, quiet: bool, ready: bool| {
        let found = Found { quiet, ..Found::new("daemon:swap-held:2".into(), "held".into(), "wait") };
        let p = Look {
            found: vec![found],
            bound: 1_000,
            again: 0,
            rounds_max: 3,
            ready,
            running: Default::default(),
            awake: None,
        };
        let events = LookNow::decide(s, &p, &By::Principal("test".into()), Instant(at)).unwrap().events;
        events.into_iter().for_each(|e| Watches::evolve(s, e));
        s.round.as_ref().map(|r| r.n)
    };
    let mut s = Watch::default();
    assert_eq!([look(&mut s, 1, true, true), look(&mut s, 2, true, true)], [None, None], "quiet");
    assert_eq!(look(&mut s, 3, false, true), None, "loud from this look on");
    let mut hushed = s.clone();
    assert_eq!(look(&mut s, 4, false, true), Some(1));
    assert_eq!([look(&mut hushed, 4, true, false), look(&mut hushed, 5, true, true)], [None, None], "hushed");
}

/// Seen 2026-12-18: after a reboot the watch's terminal came back at a shell,
/// no harness in it, and no look started it again: no round ran for hours.
#[tokio::test]
async fn a_watch_whose_harness_fell_back_to_its_shell_is_started_again_and_takes_its_round() {
    let w = World::new();
    escalated(&w).await;
    w.advance(5);
    assert_eq!(w.tick().await.watch.unwrap()["round"]["n"], 1);
    let first = watch_terminal(&w);
    w.set_screen(&first, &[crate::fixture::SHELL]);
    w.advance(5);
    let t = w.tick().await.watch.unwrap();
    let second = t["watch"].as_str().unwrap().to_string();
    assert_ne!(second, first, "a fresh session: {t}");
    assert!(w.terminal(&first).closed, "the fallen one is closed");
    // At a shell still, just as long after its start as a start may take: it is let come up.
    w.set_screen(&second, &[crate::fixture::SHELL]);
    w.advance(5);
    let t = w.tick().await.watch.unwrap();
    assert_eq!(t["watch"].as_str(), Some(second.as_str()), "kept: {t}");
    w.watch_session(false);
    w.advance(5);
    w.tick().await;
    let round = w.terminal(&second).sent.last().cloned().unwrap_or_default();
    assert!(round.contains("round 1") && round.contains("which API version?"), "the round reaches it: {round}");
    assert_eq!(w.app.doctor().await.unwrap()["watch"]["not_running"], json!(null), "it runs");
}

/// Seen 2026-12-18: the watch's screen read as at its limit (its report
/// quoted the limit dialog) from then on: never ready, it took no round for
/// two hours with 28 findings open. Whatever keeps it from one, here a turn
/// that never ends, a round
/// due `UNHEARD_BOUND_MS` with none started, its session older than that, gets the
/// watch a fresh session, which takes its round; doctor says when the last
/// round was.
#[tokio::test]
async fn a_watch_that_takes_no_round_past_the_unheard_bound_is_started_again_and_takes_it() {
    let w = World::new();
    escalated(&w).await;
    w.advance(5);
    assert_eq!(w.tick().await.watch.unwrap()["round"]["n"], 1);
    w.app.watch_report("Asked the owner.", None).await.unwrap();
    let first = watch_terminal(&w);
    w.watch_session(true);
    let last = w.app.doctor().await.unwrap()["watch"]["last_round"].clone();
    assert_eq!((last["n"].clone(), last["ended"].is_i64()), (json!(1), true), "{last}");

    // Its finding still stands: due again `round_again` (30 min) on, and
    // no round taken; a look every 5 min, the bound only past 30 min more.
    for _ in 0..12 {
        w.advance(5);
        let t = w.tick().await.watch.unwrap();
        assert_eq!((t["round"].clone(), t["watch"].as_str()), (json!(null), Some(first.as_str())), "within: {t}");
    }
    w.advance(5);
    let t = w.tick().await.watch.unwrap();
    let second = t["watch"].as_str().unwrap().to_string();
    assert_ne!(second, first, "a fresh session: {t}");
    assert!(w.terminal(&first).closed, "the one that took no round is closed");
    // The fresh one, its round unheard past the bound but itself younger,
    // keeps its session while its first turn runs.
    w.watch_session(true);
    w.advance(5);
    let t = w.tick().await.watch.unwrap();
    assert_eq!((t["round"].clone(), t["watch"].as_str()), (json!(null), Some(second.as_str())), "kept: {t}");
    w.watch_session(false);
    w.advance(5);
    assert_eq!(w.tick().await.watch.unwrap()["round"]["n"], 2, "it takes its round");
}

/// Seen 2026-12-22: a goal's later rounds said why it was stuck when its episode opened, a cause
/// gone since. A round's line and `watch next` give the finding as it is now.
#[tokio::test]
async fn a_later_round_on_an_episode_says_its_finding_as_it_is_then() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    // Two pairs, each issue waiting for the other: web#1 and web#2, web#3 and web#4.
    let on = |n: u64| n.to_string().parse::<factorium_domain::issue::Blocker>().unwrap();
    for n in 1..=4 {
        w.app.issue_add("web", &format!("t{n}"), "body", false, &[]).await.unwrap();
    }
    for (n, other) in [(1, 2), (2, 1), (3, 4), (4, 3)] {
        w.app.issue_block("web", n, on(other), Some("needs it"), false).await.unwrap();
    }
    w.app.goal_add("g", "words", &["web#2".parse().unwrap()]).await.unwrap();
    w.tick().await;
    w.advance(5);
    w.tick().await;
    w.watch_session(false);
    w.advance(5);
    assert_eq!(w.tick().await.watch.unwrap()["round"]["episode"], "goal:1");
    let sent = |w: &World| w.terminal(&watch_terminal(w)).sent.last().unwrap().clone();
    assert!(sent(&w).contains("web#2: it waits for web#1"), "{}", sent(&w));
    w.app.watch_report("Looked.", None).await.unwrap();

    w.app.goal_put(1, &["web#4".parse().unwrap()]).await.unwrap();
    w.app.goal_take(1, &[factorium_domain::issue::IssueRef::new("web", 2)]).await.unwrap();
    w.advance(35);
    assert_eq!(w.tick().await.watch.unwrap()["round"]["n"], 2);
    let line = sent(&w);
    assert!(line.contains("round 2") && line.contains("web#4: it waits for web#3"), "{line}");
    assert!(!line.contains("web#2"), "the cause it opened with is gone: {line}");
    let next = w.app.watch_next().await.unwrap();
    assert!(next["episode"]["what"].as_str().unwrap().contains("web#4"), "{next}");
}

/// If a newly opened watch session cannot be read by the backend before its status is checked,
/// it is not marked down; if its terminal has already exited, doctor reports its terminal is gone.
#[tokio::test]
async fn a_new_watch_session_unreadable_is_not_marked_down_and_one_that_exited_is_reported_gone() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU8, Ordering::SeqCst};

    let mut w = World::new();
    escalated_alone(&w).await;
    let host = w.host.clone();
    let phase = Arc::new(AtomicU8::new(0));
    let p = phase.clone();
    w.app.on_submit(move || {
        let mode = p.load(SeqCst);
        if mode == 0 {
            return;
        }
        let mut terms = host.programs.backend.terminals.lock().unwrap();
        let Some(t) = terms.values_mut().find(|t| t.title == "factorium watch" && t.alive) else {
            return;
        };
        p.store(0, SeqCst);
        if mode == 1 {
            *host.programs.backend.down.lock().unwrap() = Some("backend unreachable".into());
        } else if mode == 2 {
            t.alive = false;
        }
    });

    // Backend turns unreadable between opening the new watch session and checking its status.
    w.kill_terminal(&watch_terminal(&w));
    phase.store(1, SeqCst);
    w.advance(5);
    let t = w.tick().await.watch.unwrap();
    *w.host.programs.backend.down.lock().unwrap() = None;
    assert_eq!(t["round"], json!(null), "unreadable watch takes no round: {t}");
    let d = w.app.doctor().await.unwrap();
    assert_eq!(d["watch"]["not_running"], json!(null), "unreadable backend does not mark watch down: {d}");

    // Terminal exits immediately after opening, before watch_status inspects it.
    for t in w.host.programs.backend.terminals.lock().unwrap().values_mut() {
        if t.title == "factorium watch" {
            t.alive = false;
        }
    }
    phase.store(2, SeqCst);
    w.advance(5);
    let t = w.tick().await.watch.unwrap();
    assert_eq!(t["round"], json!(null), "exited watch takes no round: {t}");
    let not_running = w.app.doctor().await.unwrap()["watch"]["not_running"].as_str().unwrap_or_default().to_string();
    assert!(not_running.contains("its session's terminal is gone"), "{not_running}");
}

/// A finding that is not the owner's, after its round is reported and it
/// clears, starts a new round when it comes back in the same words.
#[tokio::test]
async fn a_non_owner_finding_that_clears_and_returns_in_the_same_words_starts_a_new_round() {
    let w = World::new();
    let wk = escalated(&w).await;
    w.advance(5);
    assert_eq!(w.tick().await.watch.unwrap()["round"]["n"], 1);
    w.app.watch_report("Answered: v2.", None).await.unwrap();
    w.app.watch_restart(id(&wk), "Use v2.", false).await.unwrap();
    w.advance(5);
    w.tick().await;
    assert_eq!(w.app.watch_next().await.unwrap()["episodes"], json!({}));

    // Same worker escalates with the exact same words again: starts round 2.
    w.advance(1);
    escalate(&w, &wk, "which API version?").await;
    assert_eq!(w.tick().await.watch.unwrap()["round"]["n"], 2);
}

/// Owner-only findings in general: once reported, coming back in the same
/// words starts no second round and stays unresolved in doctor; changed
/// words (`what` or `fix`), or an unreported round, starts a new round.
#[test]
fn an_owner_finding_coming_back_in_the_same_words_starts_no_round_until_its_words_change() {
    use factorium_domain::watch::{FileReport, Filed, Found, Look, LookNow, Watch, Watches};
    use factum::{Aggregate, By, Command, Instant};
    let by = By::Principal("test".into());
    let look = |s: &mut Watch, at: i64, found: Vec<Found>, ready: bool| {
        let p =
            Look { found, bound: 1_000, again: 100, rounds_max: 3, ready, running: Default::default(), awake: None };
        let events = LookNow::decide(s, &p, &by, Instant(at)).unwrap().events;
        events.into_iter().for_each(|e| Watches::evolve(s, e));
        s.round.as_ref().map(|r| (r.n, r.episode.clone()))
    };
    let report = |s: &mut Watch, at: i64, text: &str| {
        let p = Filed { text: text.into(), human: None, awake: None };
        let events = FileReport::decide(s, &p, &by, Instant(at)).unwrap().events;
        events.into_iter().for_each(|e| Watches::evolve(s, e));
    };
    let owner = |key: &str, what: &str, fix: &str| Found { owner: true, ..Found::new(key.into(), what.into(), fix) };

    let mut s = Watch::default();
    assert_eq!(look(&mut s, 10, vec![owner("host:perm", "denied A", "grant it")], true), Some((1, "host:perm".into())));
    report(&mut s, 20, "told owner A");

    // Clears, then returns in the same words (first while watch is not ready, then ready, then past `again`).
    assert_eq!(look(&mut s, 30, vec![], true), None);
    assert_eq!(s.unresolved(3).count(), 0);
    assert_eq!(look(&mut s, 40, vec![owner("host:perm", "denied A", "grant it")], false), None);
    assert_eq!(look(&mut s, 50, vec![owner("host:perm", "denied A", "grant it")], true), None);
    assert_eq!(look(&mut s, 500, vec![owner("host:perm", "denied A", "grant it")], true), None);
    assert_eq!(s.unheard_since(100, 3), None);
    let unresolved: Vec<_> = s.unresolved(3).collect();
    assert_eq!(unresolved.len(), 1);
    assert_eq!(unresolved[0].0, "host:perm");
    assert_eq!(unresolved[0].1.rounds, 1);
    assert_eq!(unresolved[0].1.ended.as_ref().and_then(|e| e.report.as_deref()), Some("told owner A"));

    // Returning alongside a new finding does not block the new finding's round.
    assert_eq!(look(&mut s, 510, vec![], true), None);
    let both = vec![owner("host:perm", "denied A", "grant it"), Found::new("other:1".into(), "broke".into(), "mend")];
    assert_eq!(look(&mut s, 520, both, true), Some((2, "other:1".into())));
    report(&mut s, 530, "mended");

    // Clears and returns with changed `what`: starts a round.
    assert_eq!(look(&mut s, 540, vec![], true), None);
    assert_eq!(
        look(&mut s, 550, vec![owner("host:perm", "denied B", "grant it")], true),
        Some((3, "host:perm".into()))
    );
    report(&mut s, 560, "told owner B");
    assert_eq!(look(&mut s, 570, vec![], true), None);
    assert_eq!(look(&mut s, 580, vec![owner("host:perm", "denied B", "grant it")], true), None);

    // Clears and returns with changed `fix`: starts a round.
    assert_eq!(look(&mut s, 590, vec![], true), None);
    assert_eq!(
        look(&mut s, 600, vec![owner("host:perm", "denied B", "grant it in settings")], true),
        Some((4, "host:perm".into()))
    );
    report(&mut s, 610, "told owner C");
    assert_eq!(look(&mut s, 620, vec![], true), None);

    // An owner finding whose round timed out unreported still starts a round when it returns.
    assert_eq!(look(&mut s, 700, vec![owner("host:cert", "expired", "renew")], true), Some((5, "host:cert".into())));
    assert_eq!(look(&mut s, 1_800, vec![owner("host:cert", "expired", "renew")], true), None);
    assert_eq!(look(&mut s, 1_900, vec![], true), None);
    assert_eq!(look(&mut s, 2_000, vec![owner("host:cert", "expired", "renew")], true), Some((6, "host:cert".into())));

    // Closing while its round is still running still remembers it once that round is reported.
    assert_eq!(look(&mut s, 2_050, vec![], true), Some((6, "host:cert".into())));
    report(&mut s, 2_060, "told owner cert");
    assert_eq!(look(&mut s, 2_100, vec![owner("host:cert", "expired", "renew")], true), None);

    // Closing and reopening while its round is still running ends with that round reported.
    assert_eq!(look(&mut s, 2_200, vec![owner("host:flap", "flapped", "fix it")], true), Some((7, "host:flap".into())));
    assert_eq!(look(&mut s, 2_210, vec![], true), Some((7, "host:flap".into())));
    assert_eq!(look(&mut s, 2_220, vec![owner("host:flap", "flapped", "fix it")], true), Some((7, "host:flap".into())));
    report(&mut s, 2_230, "told owner flap");
    assert_eq!(look(&mut s, 2_400, vec![owner("host:flap", "flapped", "fix it")], true), None);
}
