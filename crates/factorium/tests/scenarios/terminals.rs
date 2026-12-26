//! What factorium opens, factorium closes: a worker's terminal when the
//! worker ends, whatever ends it; the watch's on `factorium stop`. A close
//! counts once the backend no longer lists the terminal; one it refuses or
//! ignores is recorded, and doctor names it. Doctor names the factorium
//! terminals nothing holds. Each reads what the CLI prints.

use crate::fixture::WorkerCommands;
use factorium_domain::issue::Author;
use serde_json::{Value, json};

use crate::fixture::{CLAUDE, Terminal, World, findings, id, keyed, refused, starts, worker, worktree};

fn handle(wk: &Value) -> &str {
    wk["terminal"].as_str().unwrap()
}

async fn closed(w: &World, wk: &Value) -> bool {
    crate::fixture::closed(&w.app, handle(wk)).await
}

/// A real backend lists a terminal until its close returns, seconds for an
/// agent's: a doctor run in that time (the watch's) finds the worker still
/// holds it, so the watch never closes it in the worker's stead.
#[tokio::test]
async fn a_worker_s_terminal_is_never_an_orphan_while_it_closes() {
    let w = World::new();
    let wk = w.working(CLAUDE, "t").await;
    let found = w.doctor_while_closing();
    w.done(&wk, "a.txt", "a\n").await;
    assert!(!w.tick().await.landed.is_empty());
    assert!(closed(&w, &wk).await, "the landed worker's terminal is closed");
    w.app.issue_add("web", "u", "body", false, &[]).await.unwrap();
    w.tick().await;
    w.app.issue_close("web", 2, "not needed").await.unwrap();
    let found = found.lock().unwrap().clone();
    assert_eq!(found.len(), 2, "a doctor ran while each worker's terminal closed");
    for f in &found {
        assert_eq!(orphans(f), Vec::<String>::new(), "the worker still holds it");
    }
    assert!(closed(&w, &wk).await);
}

#[tokio::test]
async fn a_session_that_cannot_be_handed_its_brief_has_its_terminal_closed() {
    let w = World::new();
    w.checkout("web").await;
    w.kit_of(&["codex=codex"]).await;
    w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
    w.begun().await;
    w.host.programs.fault("send-refused", true);
    assert!(w.app.tick().await.is_err());
    let rows = w.app.workers(true).await.unwrap()["workers"].take();
    let rows = rows.as_array().unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(closed(&w, &rows[0]).await, "{rows:?}");

    // Its next start fails too, and the backend will not close that terminal: the
    // refusal names the terminal left open.
    *w.host.programs.backend.refuse_close.lock().unwrap() = true;
    let refused = format!("{:?}", starts(&w.app).await.unwrap_err());
    let rows = w.app.workers(true).await.unwrap()["workers"].take();
    let open = rows.as_array().unwrap().iter().find(|r| r["closed"] == false).expect("one left open");
    assert!(refused.contains(&format!("its terminal {} is not closed", handle(open))), "{refused}");
}

/// A start that fails once its session opened is undone: its terminal is
/// closed and its issue is free again, so the next tick starts it anew.
/// Each event the start records after the session opened is refused in
/// turn: the worker's start (Claude Code, briefed by its launch line), and
/// its brief given to its outbox (Codex, briefed by typing).
#[tokio::test]
async fn a_start_that_fails_after_its_session_opened_closes_it_and_frees_its_issue() {
    for (kit, kind) in [("claude-code=claude", "WorkerStarted"), ("codex=codex", "Given")] {
        let w = World::new();
        w.checkout("web").await;
        w.kit_of(&[kit]).await;
        w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
        w.begun().await;
        w.disk_refuses(kind, true);
        assert!(w.app.tick().await.is_err(), "{kind}");
        let opened: Vec<(String, Terminal)> =
            w.host.programs.backend.terminals.lock().unwrap().clone().into_iter().collect();
        let opened: Vec<_> = opened.into_iter().filter(|(_, t)| t.title == "web#1").collect();
        assert_eq!(opened.len(), 1, "{kind}: {opened:?}");
        assert!(opened[0].1.closed, "{kind}: what the start opened is closed");
        let issue = w.app.issue_show("web", 1).await.unwrap();
        assert_eq!((&issue["status"], &issue["worker"]), (&json!("ready"), &Value::Null), "{kind}: {issue}");
        assert_eq!(w.app.workers(false).await.unwrap()["workers"], json!([]), "{kind}");

        w.disk_refuses(kind, false);
        w.tick().await;
        let wk = worker(&w.app).await;
        assert_eq!((&wk["checkout"], &wk["number"]), (&json!("web"), &json!(1)), "{kind}: started anew");
        assert_ne!(handle(&wk), opened[0].0, "{kind}");
    }
}

#[tokio::test]
async fn stop_closes_the_watch_s_terminal_and_the_next_tick_starts_a_new_session() {
    let w = World::new();
    w.kit().await;
    let first = w.tick().await.watch.unwrap()["watch"].as_str().unwrap().to_string();
    let stopped = w.app.stop().await.unwrap();
    assert_eq!(stopped["watch_closed"], first);
    assert!(crate::fixture::closed(&w.app, &first).await);
    assert_eq!(w.app.doctor().await.unwrap()["watch"]["terminal"], Value::Null, "the watch has no session");

    w.advance(5);
    let second = w.tick().await.watch.unwrap()["watch"].as_str().unwrap().to_string();
    assert_ne!(second, first, "a new session");
    assert_eq!(w.app.doctor().await.unwrap()["watch"]["terminal"], second.as_str(), "the watch holds it");
}

/// The backend's terminal `handle` open again, as when closing it did not take.
fn reopen(w: &World, handle: &str) {
    let mut t = w.host.programs.backend.terminals.lock().unwrap();
    let term = t.get_mut(handle).unwrap();
    (term.alive, term.closed) = (true, false);
}

fn orphans(found: &Value) -> Vec<String> {
    keyed(found, "orphan:")
}

/// Seen 2026-11-18 (factorium#39): a scratch daemon on its own database
/// named the host daemon's watch terminal its orphan, by its title, and its
/// watch was to close it.
#[tokio::test]
async fn doctor_names_only_terminals_its_own_factorium_opened_that_nothing_holds() {
    let w = World::new();
    let wk = w.working(CLAUDE, "t").await;
    let watch = w.app.doctor().await.unwrap()["watch"]["terminal"].as_str().unwrap().to_string();
    {
        // Another daemon's, on another database: titled as this one titles its own.
        let mut t = w.host.programs.backend.terminals.lock().unwrap();
        for (handle, title) in [("other-watch", "factorium watch"), ("other-web", "web#9"), ("notes", "notes")] {
            t.insert(handle.into(), Terminal { title: title.into(), alive: true, ..Default::default() });
        }
    }
    assert_eq!(orphans(&w.app.doctor().await.unwrap()), Vec::<String>::new(), "nothing of another's, nor held");

    // Its own worker ended, and its own watch stopped, their terminals' close not taken.
    let mine = wk["terminal"].as_str().unwrap().to_string();
    w.app.issue_close("web", 1, "not needed").await.unwrap();
    w.app.stop().await.unwrap();
    reopen(&w, &mine);
    reopen(&w, &watch);
    let found = w.app.doctor().await.unwrap();
    let mut expected = vec![mine.clone(), watch.clone()];
    expected.sort();
    let mut seen = orphans(&found);
    seen.sort();
    assert_eq!(seen, expected);
    let lost = findings(&found).iter().find(|f| f["key"] == format!("orphan:{mine}")).unwrap();
    assert!(lost["fix"].as_str().unwrap().contains(&format!("factorium-rex terminal close --handle {mine}")), "{lost}");

    // A new watch session holds its own terminal; the old one stays an orphan.
    w.advance(5);
    let next = w.tick().await.watch.unwrap()["watch"].as_str().unwrap().to_string();
    let seen = orphans(&w.app.doctor().await.unwrap());
    assert!(seen.contains(&watch) && !seen.contains(&next), "{seen:?}");
}

fn unclosed(found: &Value) -> Vec<(String, String)> {
    let of = |f: &Value| Some((f["key"].as_str()?.strip_prefix("unclosed:")?.to_string(), f["what"].as_str()?.into()));
    findings(found).iter().filter_map(of).collect()
}

/// A close the backend answers and does not carry out leaves the terminal listed:
/// the worker's row says why it is not closed, and doctor names it, once.
#[tokio::test]
async fn a_close_the_backend_ignores_is_recorded_and_named_by_doctor() {
    let w = World::new();
    let wk = w.working(CLAUDE, "t").await;
    *w.host.programs.backend.ignore_close.lock().unwrap() = true;
    w.done(&wk, "a.txt", "a\n").await;
    assert!(!w.tick().await.landed.is_empty(), "it lands all the same");
    assert!(!closed(&w, &wk).await);
    let row = w.app.workers(true).await.unwrap()["workers"][0].clone();
    assert_eq!((row["status"].clone(), row["closed"].clone()), (json!("ended"), json!(false)));
    assert!(row["close_failed"].as_str().unwrap().contains("lists it still"), "{row}");
    let found = w.app.doctor().await.unwrap();
    let named = unclosed(&found);
    assert_eq!(named.len(), 1, "{found}");
    assert_eq!(named[0].0, handle(&wk));
    assert!(named[0].1.contains("web#1") && named[0].1.contains("lists it still"), "{named:?}");
    assert_eq!(orphans(&found), Vec::<String>::new(), "named once, as unclosed");

    // Closed by hand: the backend no longer lists it, and doctor no longer names it.
    *w.host.programs.backend.ignore_close.lock().unwrap() = false;
    w.host.programs.backend.terminals.lock().unwrap().get_mut(handle(&wk)).unwrap().closed = true;
    assert_eq!(unclosed(&w.app.doctor().await.unwrap()), Vec::new());
}

#[tokio::test]
async fn a_close_the_backend_refuses_is_recorded_and_named_by_doctor() {
    let w = World::new();
    let wk = w.working(CLAUDE, "t").await;
    *w.host.programs.backend.refuse_close.lock().unwrap() = true;
    w.app.issue_close("web", 1, "not needed").await.unwrap();
    let row = w.app.workers(true).await.unwrap()["workers"][0].clone();
    assert_eq!(row["closed"], false);
    assert!(row["close_failed"].as_str().unwrap().contains("refused"), "{row}");
    let named = unclosed(&w.app.doctor().await.unwrap());
    assert_eq!(named.iter().map(|(h, _)| h.as_str()).collect::<Vec<_>>(), [handle(&wk)]);
}

#[tokio::test]
async fn a_watch_terminal_left_open_by_stop_is_named_by_doctor() {
    let w = World::new();
    w.kit().await;
    let first = w.tick().await.watch.unwrap()["watch"].as_str().unwrap().to_string();
    *w.host.programs.backend.ignore_close.lock().unwrap() = true;
    assert_eq!(w.app.stop().await.unwrap()["watch_closed"], first);
    let named = unclosed(&w.app.doctor().await.unwrap());
    assert_eq!(named.len(), 1, "{named:?}");
    assert_eq!(named[0].0, first);
    assert!(named[0].1.contains("factorium watch"), "{named:?}");
}

#[tokio::test]
async fn a_landed_worker_whose_issue_close_the_store_refused_has_it_closed_on_the_next_tick() {
    let w = World::new();
    w.working(CLAUDE, "a").await;
    let wk = worker(&w.app).await;
    let tree = std::path::PathBuf::from(wk["worktree"].as_str().unwrap());
    w.done(&wk, "a", "x").await;
    // The worker is recorded landed; its issue's close is not, as if the daemon died there.
    w.gated().await;
    // The tick that starts its push beside the ticks; the next records it landed.
    assert!(w.tick_alone().await.landed.is_empty());
    w.app.held_ended().await;
    w.disk_refuses("IssueClosed", true);
    assert!(w.app.tick().await.is_err(), "the tick stops at the close");
    let issue = w.app.issue_show("web", 1).await.unwrap();
    assert_eq!((&issue["status"], &issue["worker"]), (&json!("ready"), &wk["worker"]), "open, held: {issue}");
    assert_eq!(w.app.workers(false).await.unwrap()["workers"], json!([]), "the worker ended landed");
    // About to close, it takes a record, but no more work.
    refused(w.app.comment("web", 1, "a later review", true, Author::Owner).await, "landing");
    assert_eq!(w.app.issue_comment("web", 1, "a record").await.unwrap()["delivery"], "none");

    w.disk_refuses("IssueClosed", false);
    let t = w.app.tick().await.expect("the next tick closes it");
    assert_eq!(t.closed, vec![json!({ "closed": "web#1", "commit": t.closed[0]["commit"] })], "{:?}", t.closed);
    assert!(t.closed[0]["commit"].is_string());
    assert!(t.landed.is_empty(), "not landed again: {:?}", t.landed);
    assert_eq!(w.app.issue_show("web", 1).await.unwrap()["status"], "closed");
    assert!(!tree.exists(), "and its worktree goes, as a landed worker's does");
    assert!(w.app.tick().await.unwrap().closed.is_empty(), "once");
}

/// Issue 1's worker, its worktree holding a commit of its own, ended
/// waiting for a human and its issue ready again: its worktree.
async fn ended_keeping_its_worktree(w: &World, wk: &Value) -> std::path::PathBuf {
    let tree = crate::fixture::worktree(wk);
    w.commit(&tree, "kept.txt", "x");
    w.app.issue_wait_for_human("web", 1, "later").await.unwrap();
    tree
}

#[tokio::test]
async fn an_attempt_resuming_a_worktree_clears_the_terminals_an_earlier_one_left() {
    let w = World::new();
    let wk = w.working(CLAUDE, "t").await;
    let tree = ended_keeping_its_worktree(&w, &wk).await;
    assert!(tree.exists(), "its worktree is kept");
    assert!(closed(&w, &wk).await, "the ended worker's terminal is closed");
    assert_eq!(w.terminals_in(&tree), Vec::<String>::new(), "none is left open there");
    // A terminal left in the worktree since: one the owner opened, or one an
    // older factorium ended without closing.
    let left = Terminal { worktree: tree.clone(), title: "left".into(), ..Default::default() };
    w.host.programs.backend.terminals.lock().unwrap().insert("left".into(), left);
    w.app.settings_set_given(Some("backend"), Some("factorium-orca")).await.unwrap();
    w.host.ran.lock().unwrap().clear();
    w.app.issue_ready("web", 1).await.unwrap();
    w.tick().await.started.unwrap();
    assert_eq!(w.terminals_in(&tree), vec![handle(&worker(&w.app).await).to_string()]);
    assert!(ran_on(&w, "terminal open").iter().any(|l| l.starts_with("factorium-orca ")));
    w.run().issue_close("web", 1, "done").await.unwrap();
    for verb in ["worktree clear", "worktree remove"] {
        let calls = ran_on(&w, verb);
        assert!(!calls.is_empty() && calls.iter().all(|l| l.starts_with("factorium-rex ")), "{calls:?}");
    }
}

#[tokio::test]
async fn fresh_commands_use_the_configured_backend() {
    // Orca alone would also pass for a discard treated as a legacy worker.
    for backend in ["factorium-orca", "factorium-rex"] {
        let w = World::new();
        let repo = w.checkout("web").await;
        let tip = w.remote_tip("web", "proving");
        let tree = factorium_host::Backend::new(&*w.host, backend)
            .worktree(&repo, "web-9-1", "factorium/web-9-1", &tip, "no issue here")
            .unwrap();
        w.app.settings_set_given(Some("backend"), Some(backend)).await.unwrap();
        let check = |verb: &str| {
            let calls = ran_on(&w, verb);
            assert!(
                !calls.is_empty() && calls.iter().all(|c| c.starts_with(&format!("{backend} "))),
                "{verb}: {calls:?}"
            );
        };

        w.host.ran.lock().unwrap().clear();
        w.run().discard_orphaned(&tree).await.unwrap();
        check("worktree remove");
        assert!(!tree.exists());

        let ran = w.run().heavy_run_as(&w.dir, "echo routed", Default::default()).await.unwrap();
        assert_eq!(ran["ok"], true, "{ran}");
        check("terminal run");

        w.host.ran.lock().unwrap().clear();
        w.run().doctor().await.unwrap();
        check("terminal list");
        check("worktree list");
        let reset = w.app.settings_set_given(Some("backend"), Some("")).await.unwrap();
        assert_eq!(reset["value"], "factorium-rex");
        assert_eq!(reset["default"], reset["value"]);
    }
}

#[tokio::test]
async fn switching_backend_routes_existing_and_new_sessions_to_their_own_backend() {
    let w = World::new();
    // First worker starts under default backend (`factorium-rex`).
    let wk1 = w.working(CLAUDE, "first").await;
    let h1 = handle(&wk1).to_string();

    // Switch backend to `factorium-orca` while wk1 is still live.
    w.app.settings_set_given(Some("backend"), Some("factorium-orca")).await.unwrap();
    w.host.ran.lock().unwrap().clear();

    // New issue starts under `factorium-orca` with `--group factorium:web`.
    w.app.issue_add("web", "second", "body", false, Default::default()).await.unwrap();
    let started = w.tick().await.started.expect("second worker starts under factorium-orca");
    assert!(started["worker"].is_string());

    let ran_after_start = w.host.ran.lock().unwrap().clone();
    assert!(
        ran_after_start
            .iter()
            .any(|l| l.starts_with("factorium-orca terminal open") && l.contains("--group factorium:web")),
        "new worker opens via factorium-orca with checkout group: {ran_after_start:?}"
    );
    assert!(
        ran_after_start.iter().any(|l| l.starts_with("factorium-rex terminal screen") && l.contains(&h1)),
        "existing worker still read via factorium-rex: {ran_after_start:?}"
    );

    // Closing wk1 routes its close to `factorium-rex`, not `factorium-orca`.
    w.host.ran.lock().unwrap().clear();
    w.app.issue_close("web", 1, "done").await.unwrap();
    let ran_after_close = w.host.ran.lock().unwrap().clone();
    assert!(
        ran_after_close.iter().any(|l| l.starts_with("factorium-rex terminal close") && l.contains(&h1)),
        "existing worker closes via factorium-rex: {ran_after_close:?}"
    );
}

/// The backend calls on terminal or worktree `of`, as the host ran them.
fn ran_on(w: &World, of: &str) -> Vec<String> {
    w.host.ran.lock().unwrap().iter().filter(|l| l.starts_with("factorium-") && l.contains(of)).cloned().collect()
}

/// A session that records no backend was opened before backends were
/// recorded (ADR 0070), through `factorium-orca`: its worker, its watch, its terminal's
/// close and its worktree are reached through `factorium-orca`, whatever
/// `backend` is set to now.
#[tokio::test]
async fn sessions_that_record_no_backend_are_reached_through_the_backend_that_opened_everything_before() {
    let w = World::new();
    let wk = w.working(CLAUDE, "t").await;
    let watch = w.app.doctor().await.unwrap()["watch"]["terminal"].as_str().expect("the watch runs").to_string();
    let (term, tree) = (handle(&wk).to_string(), crate::fixture::worktree(&wk).to_string_lossy().into_owned());
    w.sessions_as_code_before_backends_wrote_them();
    w.app.settings_set_given(Some("backend"), Some("factorium-rex")).await.unwrap();
    w.host.ran.lock().unwrap().clear();

    w.app.watch_tell(crate::fixture::id(&wk), "use v2", false).await.unwrap();
    w.app.worker_escalate(crate::fixture::id(&wk), "which API?").await.unwrap();
    w.app.watch_restart(crate::fixture::id(&wk), "use v2.", false).await.unwrap();
    w.app.issue_comment("web", 1, "and log it").await.unwrap();
    w.tick().await;
    w.done(&wk, "a.txt", "a\n").await;
    assert!(!w.tick().await.landed.is_empty());
    assert!(closed(&w, &wk).await);
    assert_eq!(w.app.stop().await.unwrap()["watch_closed"], watch);

    for (of, verbs) in [(&term, &["deliver", "close"][..]), (&tree, &[][..]), (&watch, &["close"][..])] {
        let ran = ran_on(&w, of);
        assert!(!ran.is_empty(), "{of} is reached");
        assert!(ran.iter().all(|l| l.starts_with("factorium-orca ")), "{of} only through factorium-orca: {ran:?}");
        for verb in verbs {
            assert!(ran.iter().any(|l| l.contains(&format!("terminal {verb}"))), "{of}: {verb}: {ran:?}");
        }
    }
}

#[tokio::test]
async fn line_idle_and_program_jobs_run_through_the_backend_while_worker_commands_stay_local() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    let toml = concat!(
        "[gate]\nfast = \"echo fast-ok\"\nslow = \"echo slow-ok\"\n\n",
        "[cut]\nsteps = [\"echo $FACTORIUM_VERSION > VERSION\"]\nformula = \"web\"\n\n",
        "[idle]\nsteps = [\"echo idle-ok\"]\nevery = 3600\nlimit = 60\n",
    );
    w.land_by_hand("web", "factorium.toml", toml);
    w.app.issue_add("web", "work", "body", false, &[]).await.unwrap();
    w.tick().await;
    let wk = worker(&w.app).await;
    w.commit(&worktree(&wk), "a", "x");

    // A worker already runs in its own terminal.
    w.host.ran.lock().unwrap().clear();
    assert_eq!(w.app.worker_exclusive(Some(id(&wk)), &worktree(&wk), "true").await.unwrap()["ok"], true);
    assert_eq!(w.app.worker_gate(id(&wk)).await.unwrap()["green"], true);
    let local = w.host.ran.lock().unwrap().clone();
    assert!(
        !local.iter().any(|l| l.contains("terminal run")),
        "worker exclusive / worker gate must not call terminal run: {local:?}"
    );

    assert_eq!(w.app.heavy_run_as(&w.dir, "true", Default::default()).await.unwrap()["ok"], true);
    assert!(ran_on(&w, "terminal run").iter().any(|l| l.starts_with("factorium-rex terminal run ")));

    // Commit another file so the landing tree is fresh and runs the landing fast gate.
    w.commit(&worktree(&wk), "b", "y");

    // Landing fast gate, promotion slow gate, cut, and idle work all route through `<backend> terminal run`.
    w.host.ran.lock().unwrap().clear();
    w.app.worker_done(id(&wk), None).await.unwrap();
    let t = w.tick().await;
    assert_eq!(t.landed[0]["landed"], "web#1", "{t:?}");
    assert!(t.lines.iter().any(|l| l["promoted"] == "web"), "{:?}", t.lines);
    assert!(t.lines.iter().any(|l| l["cut"] == "web" && l["failed"].is_null()), "{:?}", t.lines);

    let has = |bin: &str, title: &str, extra: &str| {
        w.host.ran.lock().unwrap().iter().any(|l| {
            l.starts_with(&format!("{bin} terminal run --dir "))
                && l.contains(&format!("--title {title}"))
                && l.contains("--group factorium:web")
                && l.contains("--timeout ")
                && l.contains("--command ")
                && l.contains(extra)
        })
    };
    assert!(has("factorium-rex", "fast gate of web", ""), "landing fast gate");
    assert!(has("factorium-rex", "slow gate of web", ""), "promotion slow gate");
    assert!(has("factorium-rex", "cut of web", "FACTORIUM_VERSION="), "cut preserves env");
    assert!(has("factorium-rex", "cut of web", "nice -n 10"), "cut preserves background priority");
    assert!(
        has("factorium-rex", "idle work of web", "--timeout 60 --command"),
        "idle work passes remaining deadline timeout"
    );
    assert!(has("factorium-rex", "idle work of web", "nice -n 10"), "idle work preserves background priority");

    // Switching `backend` routes subsequent idle work to the newly configured backend.
    w.app.settings_set_given(Some("backend"), Some("factorium-orca")).await.unwrap();
    w.host.ran.lock().unwrap().clear();
    // The first run ended: the host runs one at a time.
    w.app.beside_ended().await;
    w.advance(61);
    w.tick().await;
    assert!(has("factorium-orca", "idle work of web", "nice -n 10"), "idle work follows backend setting");
}

/// A heavy run's command is its terminal's label, and Rex refuses a label past
/// 128 characters (`label must be at most 128 characters`): a command of 400
/// characters or more starts, labelled by its start, and doctor shows it whole.
#[tokio::test]
async fn a_heavy_run_of_a_long_command_starts_labelled_by_its_start_and_doctor_shows_it_whole() {
    let w = World::new();
    let dir = w.dir.join("long");
    let holds = w.holds(&dir);
    let line = format!("{holds} # {}", "x".repeat(400usize.saturating_sub(holds.chars().count()).max(10)));
    assert!(line.chars().count() >= 400);
    let (started, ended) = (dir.join("started"), w.dir.join("long-ended"));
    let looks = async {
        while !started.exists() && !ended.exists() {
            tokio::time::sleep(crate::fixture::LOOK).await;
        }
        if !started.exists() {
            return;
        }
        let doctor = w.run().doctor().await.unwrap();
        let host = doctor["resources"].as_array().unwrap().iter().find(|r| r["name"] == "host").unwrap().clone();
        assert_eq!(host["holders"][0]["what"], line.as_str(), "{host}");
        std::fs::write(dir.join("release"), "").unwrap();
    };
    let run = w.run();
    let (ran, ()) = tokio::time::timeout(crate::fixture::STUCK, async {
        let ran = async {
            let ran = run.heavy_run_as(&w.dir, &line, Default::default()).await;
            std::fs::write(&ended, "").unwrap();
            ran
        };
        tokio::join!(ran, looks)
    })
    .await
    .expect("the run ends");
    let ran = ran.unwrap();
    assert_eq!(ran["ok"], true, "{ran}");
    let sent = ran_on(&w, "terminal run");
    assert!(sent.iter().any(|l| l.contains(&format!("--title {}…", line[..127].trim_end()))), "{sent:?}");
}
