//! A push of the line that origin refuses for good: an archived repo, lost rights, a protected
//! branch. Seen from 2026-12-25 on: a landing's push to an archived repo was refused 2,841 times
//! in 41 hours, stacked again each time, and doctor said nothing.

use std::path::{Path, PathBuf};

use crate::fixture::{CLAUDE, World, program, worker};

/// What GitHub says of a push to an archived repo.
const ARCHIVED: &str = "This repository was archived so it is read-only.";
const PROTECTED: &str = "error: GH006: Protected branch update failed.";

/// Web's origin refuses each push of `branch`, saying `words`: the file that holds a line for each.
fn refuse(w: &World, branch: &str, words: &str) -> PathBuf {
    let tries = w.dir.join("refused");
    let script = format!(
        "#!/bin/sh\n[ \"$1\" = refs/heads/{branch} ] || exit 0\necho x >> '{}'\necho '{words}' >&2\nexit 1\n",
        tries.display()
    );
    let hook = hook(w);
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    program(&hook, &script);
    tries
}

fn hook(w: &World) -> PathBuf {
    w.dir.join("remotes/web.git/hooks/update")
}

fn tried(tries: &Path) -> usize {
    std::fs::read_to_string(tries).unwrap_or_default().lines().count()
}

/// Doctor's findings, but that the fixture's harness wrote no session of the worker that lands.
async fn line_findings(w: &World) -> Vec<String> {
    w.finding_keys().await.into_iter().filter(|k| !k.starts_with("unrecorded:")).collect()
}

/// Ticks `minutes` on: how many pushes were refused by then.
async fn after(w: &World, minutes: i64, tries: &Path) -> usize {
    w.advance(minutes);
    w.tick().await;
    tried(tries)
}

#[tokio::test]
async fn a_landing_s_push_to_an_archived_repo_is_a_finding_at_once_and_clears_as_a_push_goes_through() {
    let w = World::new();
    w.working(CLAUDE, "a").await;
    let tries = refuse(&w, "proving", ARCHIVED);
    w.done(&worker(&w.app).await, "a", "x").await;
    w.tick().await;
    let found = w.finding("push:web:landing").await.expect("a finding after the first");
    let what = found["what"].as_str().unwrap();
    assert!(what.contains("web") && what.contains("refused once") && what.contains(ARCHIVED), "{what}");
    assert_eq!(after(&w, 0, &tries).await, 1, "not at each tick");
    assert_eq!(after(&w, 14, &tries).await, 1);
    assert_eq!(after(&w, 1, &tries).await, 2, "tried on, 15 min apart");
    assert_eq!(line_findings(&w).await, ["push:web:landing"], "its landing's wait is no finding of its own");
    std::fs::remove_file(hook(&w)).unwrap();
    w.advance(15);
    assert_eq!(w.tick().await.landed[0]["landed"], "web#1");
    assert_eq!(line_findings(&w).await, Vec::<String>::new());
}

#[tokio::test]
async fn a_landing_s_push_refused_otherwise_is_a_finding_past_the_stall_bound_and_tried_less_and_less_often() {
    let w = World::new();
    w.working(CLAUDE, "a").await;
    let tries = refuse(&w, "proving", PROTECTED);
    w.done(&worker(&w.app).await, "a", "x").await;
    w.tick().await;
    let since = factorium_domain::when::utc(w.app_now());
    assert_eq!(after(&w, 0, &tries).await, 2, "a first refusal, as of a tip that moved, is tried again at once");
    // Minutes since the first, and the pushes refused by then.
    for (minutes, refused) in [(0, 2), (1, 3), (1, 3), (1, 4), (4, 4), (1, 5), (2, 5)] {
        assert_eq!(after(&w, minutes, &tries).await, refused);
        assert_eq!(line_findings(&w).await, Vec::<String>::new());
    }
    w.advance(1);
    let found = w.finding("push:web:landing").await.expect("past the stall bound");
    let what = found["what"].as_str().unwrap();
    assert!(what.contains("5 times") && what.contains(&since) && what.contains(PROTECTED), "{what}");
    assert_eq!(line_findings(&w).await, ["push:web:landing"]);
    std::fs::remove_file(hook(&w)).unwrap();
    w.advance(12);
    assert_eq!(w.tick().await.landed[0]["landed"], "web#1");
    assert_eq!(line_findings(&w).await, Vec::<String>::new());
}

#[tokio::test]
async fn a_push_refused_once_and_not_tried_again_yet_is_no_finding_however_long_ago() {
    let w = World::new();
    w.working(CLAUDE, "a").await;
    let tries = refuse(&w, "proving", PROTECTED);
    w.done(&worker(&w.app).await, "a", "x").await;
    assert_eq!(after(&w, 0, &tries).await, 1);
    // No tick meanwhile, as with the daemon down.
    w.advance(61);
    assert_eq!(w.finding("push:web:landing").await, None);
}

#[tokio::test]
async fn a_promotion_s_refused_push_is_a_finding_of_its_own_and_one_by_hand_tries_now() {
    let w = World::new();
    w.two_at_work().await;
    let landed = w.lands("web", 1, "a").await;
    let tries = refuse(&w, "main", ARCHIVED);
    assert_eq!(after(&w, 61, &tries).await, 1);
    assert_eq!(after(&w, 14, &tries).await, 1, "not at each tick");
    assert_eq!(line_findings(&w).await, ["push:web:promotion"], "past its bound, it is this finding alone");
    let by_hand = w.app.promote("web").await.unwrap();
    assert!(by_hand["retry"].as_str().unwrap().contains(ARCHIVED), "{by_hand}");
    assert_eq!(tried(&tries), 2);
    let found = w.finding("push:web:promotion").await.unwrap();
    assert!(found["what"].as_str().unwrap().contains("2 times"), "{found}");
    std::fs::remove_file(hook(&w)).unwrap();
    assert_eq!(w.app.promote("web").await.unwrap()["promoted"], "web");
    assert_eq!(w.remote_tip("web", "main"), landed.commit);
    assert_eq!(line_findings(&w).await, Vec::<String>::new());
}
