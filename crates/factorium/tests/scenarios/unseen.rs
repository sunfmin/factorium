//! A comment is never lost as its worker hands in (ADR 0022, ADR 0028):
//! `worker done` is refused while the worker has not seen one, showing it,
//! and `issue comment --unless-landing` is refused once the issue can take
//! no more work.

use std::sync::{Arc, Barrier};

use factorium::{Answer, App};
use factorium_domain::issue::Author;
use serde_json::Value;

use crate::fixture::{BackendCall, CLAUDE, World, another, id, refused, worker, worktree};

/// The worker on web#1, a comment queued behind its running turn; with
/// `commits`, its work is committed.
async fn queued(kit: &str, commits: bool) -> (World, Value) {
    let w = World::new();
    let wk = w.working(kit, "t").await;
    if commits {
        w.commit(&worktree(&wk), "a.txt", "x");
    }
    w.set_busy(wk["terminal"].as_str().unwrap(), true, false);
    assert_eq!(w.app.issue_comment("web", 1, "use the v2 API").await.unwrap()["delivery"], "queued");
    (w, wk)
}

#[tokio::test]
async fn done_is_refused_while_a_comment_is_queued_unseen_and_taken_once_it_showed_it() {
    for (kit, no_landing) in [(CLAUDE, None), (CLAUDE, Some("published")), ("codex=codex", None)] {
        let (w, wk) = queued(kit, no_landing.is_none()).await;
        let r = w.app.worker_done(id(&wk), no_landing).await.unwrap_err();
        assert_eq!(r.code, "unseen_comments", "{kit} {no_landing:?}: {r}");
        assert!(r.message.contains("use the v2 API") && r.message.contains("run done again"), "{r}");
        assert_eq!(worker(&w.app).await["status"], "working");

        w.app.worker_done(id(&wk), no_landing).await.unwrap();
        assert_ne!(worker(&w.app).await["status"], "working", "{kit} {no_landing:?}");
    }
}

/// Shown in the refusal, it is typed no more, and no bound on its wait
/// takes the worker from its landing.
#[tokio::test]
async fn a_comment_done_showed_is_not_typed_again_nor_found_missed() {
    let (w, wk) = queued(CLAUDE, true).await;
    let handle = wk["terminal"].as_str().unwrap();
    refused(w.app.worker_done(id(&wk), None).await, "unseen_comments");
    let typed = w.terminal(handle).sent.len();
    w.set_busy(handle, false, false);
    w.advance(11);
    w.tick().await;
    assert_eq!(w.terminal(handle).sent.len(), typed);
    assert_eq!(worker(&w.app).await["status"], "working");
    let outbox = w.app.outbox_of(Some(id(&wk))).await.unwrap();
    let last = outbox["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(last["outcome"]["outcome"], "shown", "{outbox}");
}

/// Refused for another reason, `done` says that reason alone.
#[tokio::test]
async fn done_refused_for_another_reason_speaks_of_no_comments() {
    let w = World::new();
    let wk = w.working(CLAUDE, "t").await;
    w.app.worker_done(id(&wk), Some("published")).await.unwrap();
    let r = w.app.worker_done(id(&wk), Some("published")).await.unwrap_err();
    assert_eq!((r.code.as_str(), r.message.as_str()), ("not_working", "only a working worker finishes"));
}

/// What the worker has seen, or said itself, holds back no `done`.
#[tokio::test]
async fn done_is_taken_past_comments_the_worker_read_or_wrote() {
    // Typed at its idle prompt, and its own.
    let w = World::new();
    let wk = w.working(CLAUDE, "t").await;
    assert_eq!(w.app.issue_comment("web", 1, "use v2").await.unwrap()["delivery"], "submitted");
    w.app.worker_comment(id(&wk), "took 4.1s").await.unwrap();
    w.done(&wk, "a.txt", "x").await;

    // Queued, then taken within the turn, as its session file says.
    let (w, wk) = queued(CLAUDE, true).await;
    let said = "factorium (a comment on your issue): use the v2 API";
    assert!(w.took(wk["terminal"].as_str().unwrap(), said, (w.app_now() / 1000) as u64));
    w.app.worker_done(id(&wk), None).await.unwrap();

    // Made while it waited, and carried by the line that sent it back.
    let w = World::new();
    let wk = w.working(CLAUDE, "t").await;
    w.app.worker_escalate(id(&wk), "which API?").await.unwrap();
    assert_eq!(w.app.issue_comment("web", 1, "v2").await.unwrap()["delivery"], "watch");
    w.app.watch_restart(id(&wk), "see the comment", false).await.unwrap();
    w.done(&wk, "a.txt", "x").await;
}

/// The watch's word is a comment for the worker too; so is one that could
/// not be typed, and one the line that sent it back still carries unread.
#[tokio::test]
async fn done_shows_the_watch_s_word_and_what_never_reached_the_session() {
    let (w, wk) = queued(CLAUDE, true).await;
    w.app.watch_tell(id(&wk), "and log it", false).await.unwrap();
    w.host.programs.fault("send-refused", true);
    w.app.issue_comment("web", 1, "in JSON").await.unwrap();
    let r = w.app.worker_done(id(&wk), None).await.unwrap_err();
    assert!(r.message.ends_with("use the v2 API\n\nand log it\n\nin JSON"), "{r}");
    w.app.worker_done(id(&wk), None).await.unwrap();

    let w = World::new();
    let wk = w.working(CLAUDE, "t").await;
    w.commit(&worktree(&wk), "a.txt", "x");
    w.app.worker_escalate(id(&wk), "which API?").await.unwrap();
    w.app.issue_comment("web", 1, "v2").await.unwrap();
    w.set_busy(wk["terminal"].as_str().unwrap(), true, false);
    w.app.watch_restart(id(&wk), "as the owner says", false).await.unwrap();
    let r = w.app.worker_done(id(&wk), None).await.unwrap_err();
    assert!(r.code == "unseen_comments" && r.message.ends_with("v2\n\nas the owner says"), "{r}");
}

async fn join(w: &World) -> Answer {
    w.app.comment("web", 1, "a later review", true, Author::Owner).await
}

/// Refused with `code`, and no comment recorded.
async fn not_joined(w: &World, code: &str) {
    let before = w.comments("web", 1).await;
    refused(join(w).await, code);
    assert_eq!(w.comments("web", 1).await, before, "{code}");
}

#[tokio::test]
async fn unless_landing_a_comment_is_taken_where_work_can_still_take_it() {
    let w = World::new();
    w.checkout("web").await;
    w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
    let ready = join(&w).await.unwrap();
    assert_eq!((&ready["status"], &ready["delivery"]), (&"ready".into(), &"none".into()));
    refused(w.app.comment("web", 1, " ", true, Author::Owner).await, "no_text");
    refused(w.app.comment("web", 9, "x", true, Author::Owner).await, "no_issue");

    let w = World::new();
    w.working(CLAUDE, "t").await;
    let working = join(&w).await.unwrap();
    assert_eq!((&working["status"], &working["delivery"]), (&"working".into(), &"submitted".into()));

    w.app.issue_add("web", "two", "body", false, &[]).await.unwrap();
    w.app.issue_block("web", 1, 2, Some("needs its change"), false).await.unwrap();
    assert_eq!(join(&w).await.unwrap()["status"], "parked");
    assert_eq!(w.comments("web", 1).await.len(), 2);
}

#[tokio::test]
async fn unless_landing_a_comment_is_refused_where_no_work_takes_it() {
    let w = World::new();
    let wk = w.working(CLAUDE, "t").await;
    w.done(&wk, "a.txt", "x").await;
    not_joined(&w, "landing").await;
    w.app.issue_comment("web", 1, "a record").await.expect("without the option it is taken");
    w.until_landed().await;
    not_joined(&w, "closed").await;

    let w = World::new();
    let wk = w.working(CLAUDE, "t").await;
    w.app.worker_done(id(&wk), Some("published")).await.unwrap();
    not_joined(&w, "landing").await;

    let w = World::new();
    w.working(CLAUDE, "t").await;
    w.app.issue_wait_for_human("web", 1, "a decision").await.unwrap();
    not_joined(&w, "waiting_for_human").await;
}

#[tokio::test]
async fn a_red_landing_that_gave_the_issue_back_takes_comments_again() {
    let w = World::new();
    let wk = w.working(CLAUDE, "t").await;
    w.done(&wk, "RED", "x").await;
    not_joined(&w, "landing").await;
    w.tick().await;
    assert_eq!(worker(&w.app).await["status"], "working");
    assert_eq!(join(&w).await.unwrap()["status"], "working");
}

/// A comment and a `done` at the same moment, each a process of its own:
/// one is first, and the other is refused.
#[test]
fn a_comment_and_a_done_at_once_never_both_pass() {
    for no_landing in [None, Some("published")] {
        for _ in 0..3 {
            let (w, wk) = crate::fixture::block_on(async {
                let w = World::new();
                let wk = w.working(CLAUDE, "t").await;
                if no_landing.is_none() {
                    w.commit(&worktree(&wk), "a.txt", "x");
                }
                w.set_busy(wk["terminal"].as_str().unwrap(), true, false);
                (w, wk)
            });
            let (db, host, worker) = (w.db.clone(), w.host.clone(), id(&wk));
            let start = Arc::new(Barrier::new(2));
            let (said, done) = std::thread::scope(|s| {
                let said = s.spawn(|| {
                    let start = start.clone();
                    another(&db, &host, async move |app: App| {
                        start.wait();
                        app.comment("web", 1, "a later review", true, Author::Owner).await
                    })
                });
                let done = another(&db, &host, {
                    let start = start.clone();
                    async move |app: App| {
                        start.wait();
                        app.worker_done(worker, no_landing).await
                    }
                });
                (said.join().unwrap().unwrap(), done.unwrap())
            });
            let recorded = crate::fixture::block_on(w.comments("web", 1)).len();
            match (said, done) {
                (Ok(_), Err(r)) => {
                    assert_eq!((r.code.as_str(), recorded), ("unseen_comments", 1));
                    assert!(r.message.contains("a later review"), "{r}");
                }
                (Err(r), Ok(_)) => assert_eq!((r.code.as_str(), recorded), ("landing", 0)),
                both => panic!("{both:?}"),
            }
        }
    }
}

/// Its worker leaves the issue after the comment read who holds it: the
/// comment is recorded all the same, for the next worker's brief.
#[tokio::test]
async fn a_comment_made_as_its_worker_leaves_is_recorded_for_the_next() {
    let mut w = World::new();
    w.working(CLAUDE, "t").await;
    let (db, host) = (w.db.clone(), w.host.clone());
    let once = std::sync::Once::new();
    w.app.on_submit(move || {
        once.call_once(|| {
            let left = another(&db, &host, async |app: App| app.issue_wait_for_human("web", 1, "a decision").await);
            left.unwrap().unwrap();
        })
    });
    let said = w.app.issue_comment("web", 1, "use v2").await.unwrap();
    assert_eq!((&said["status"], &said["delivery"]), (&"waiting_for_human".into(), &"none".into()));
    assert_eq!(w.comments("web", 1).await.len(), 1);
}

/// A comment made once a worker took the issue and before it is recorded
/// started, its brief written without it, reaches it as it starts, once.
#[tokio::test]
async fn a_comment_made_while_its_worker_starts_is_never_lost() {
    let w = World::new();
    w.checkout("web").await;
    w.kit_of(&[CLAUDE]).await;
    w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
    // In its brief, it stands for no other.
    w.app.issue_comment("web", 1, "an earlier one").await.unwrap();
    let (db, host) = (w.db.clone(), w.host.clone());
    // The worker's terminal alone: the watch's opens after it.
    let mut made = false;
    w.host.programs.backend.on(BackendCall::Open, move |_: &str| {
        if std::mem::replace(&mut made, true) {
            return;
        }
        let said =
            another(&db, &host, async |app: App| app.comment("web", 1, "a later review", true, Author::Owner).await);
        assert_eq!(said.unwrap().unwrap()["delivery"], "starting");
    });
    w.tick().await;
    w.host.programs.backend.off(BackendCall::Open);
    let wk = worker(&w.app).await;
    let sent = w.terminal(wk["terminal"].as_str().unwrap()).sent;
    assert_eq!(sent.iter().filter(|s| s.contains("a later review")).count(), 1, "{sent:?}");
    w.done(&wk, "a.txt", "x").await;
}

/// A comment delivered in the worker's turn, then an escalate in that
/// turn: refused, quoting it, nothing kept nor handed to the watch; the
/// escalate after, with no newer comment, goes through.
#[tokio::test]
async fn escalate_is_refused_past_a_comment_delivered_in_the_turn_and_quotes_it() {
    let w = World::new();
    let wk = w.working(CLAUDE, "t").await;
    w.set_busy(wk["terminal"].as_str().unwrap(), true, false);
    w.clock.advance(5_000);
    let delivery = w.app.issue_comment("web", 1, "point at tide-cli#70\ninstead").await.unwrap()["delivery"].take();
    assert_eq!(delivery, "queued");
    let before = w.comments("web", 1).await;
    let r = w.app.worker_escalate(id(&wk), "A, B or C?").await.unwrap_err();
    assert_eq!(r.code, "unread_comments", "{r}");
    assert!(
        r.message.contains("escalate again only if") && r.message.ends_with("point at tide-cli#70 | instead"),
        "{r}"
    );
    assert_eq!(w.comments("web", 1).await, before);
    assert_eq!(worker(&w.app).await["status"], "working");

    w.app.worker_escalate(id(&wk), "still: A, B or C?").await.unwrap();
    assert_eq!(worker(&w.app).await["status"], "waiting");
}

/// With no comment delivered in its turn, escalate goes through as ever:
/// one that opened the turn, or came before it, was read. Its session not
/// saying, the turn began at the last of its word on its issue and the
/// message that started a turn.
#[tokio::test]
async fn escalate_is_taken_past_comments_before_its_turn() {
    let w = World::new();
    let wk = w.working(CLAUDE, "t").await;
    w.app.worker_escalate(id(&wk), "which API?").await.unwrap();

    for opened in [true, false] {
        let w = World::new();
        let wk = w.working(CLAUDE, "t").await;
        w.app.worker_comment(id(&wk), "reading the body").await.unwrap();
        w.clock.advance(5_000);
        assert_eq!(w.app.issue_comment("web", 1, "use v2").await.unwrap()["delivery"], "submitted");
        if opened {
            w.set_busy(wk["terminal"].as_str().unwrap(), true, false);
        }
        w.app.worker_escalate(id(&wk), "which API?").await.unwrap();
        assert_eq!(worker(&w.app).await["status"], "waiting", "{opened}");
    }
}

/// The comment that opened the turn, delivered in the same second as the
/// start the session records, is of no later turn: escalate goes through.
#[tokio::test]
async fn escalate_is_taken_past_the_comment_that_opened_the_turn_in_its_second() {
    let w = World::new();
    let wk = w.working(CLAUDE, "t").await;
    w.clock.advance(5_500 - w.app_now() % 1_000);
    assert_eq!(w.app.issue_comment("web", 1, "use v2").await.unwrap()["delivery"], "submitted");
    w.set_busy(wk["terminal"].as_str().unwrap(), true, false);
    w.app.worker_escalate(id(&wk), "which API?").await.unwrap();
    assert_eq!(worker(&w.app).await["status"], "waiting");
}

/// Its session's turn not open, a comment queued past the worker's own
/// word is unread: only the worker's comments move the turn's start.
#[tokio::test]
async fn escalate_is_refused_past_a_queued_comment_with_no_open_turn() {
    let w = World::new();
    let wk = w.working(CLAUDE, "t").await;
    let terminal = wk["terminal"].as_str().unwrap();
    w.app.worker_comment(id(&wk), "reading the body").await.unwrap();
    w.clock.advance(5_000);
    w.set_busy(terminal, true, false);
    assert_eq!(w.app.issue_comment("web", 1, "use v2").await.unwrap()["delivery"], "queued");
    w.set_busy(terminal, false, false);
    let r = w.app.worker_escalate(id(&wk), "which API?").await.unwrap_err();
    assert!(r.code == "unread_comments" && r.message.ends_with("use v2"), "{r}");
}
