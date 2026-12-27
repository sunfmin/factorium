//! A cut whose release host had no room for it: its script says so by the exit code 75
//! (EX_TEMPFAIL). Seen from 2026-12-23 on: GitHub often gave the tap's release job no Mac, and the
//! cuts of five repos each failed twice and became a round of the watch's, with nothing to mend.

use serde_json::{Value, json};

use factorium_domain::line::{Line, LineEvent, NoRoom};

use crate::fixture::{LOOK, World, bounded, worker};

/// web#1 lands on a base whose `[cut]` is `cut`, its `$TRY` a line in `tries` and that try's
/// number; its first cut is recorded.
async fn cut_first(w: &World, cut: &str) -> Value {
    w.checkout("web").await;
    w.kit().await;
    let tries = w.dir.join("tries").display().to_string();
    let cut = cut.replace("$TRY", &format!("echo x >> {tries}; n=$(grep -c x {tries})"));
    w.land_by_hand("web", "factorium.toml", &format!("[gate]\nfast = \"true\"\n\n[cut]\n{cut}\n"));
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    w.tick().await;
    w.done(&worker(&w.app).await, "a", "x").await;
    recorded(w).await
}

/// Web's cut, once a tick recorded it: one in its `wait` runs beside the ticks.
async fn recorded(w: &World) -> Value {
    bounded("the cut's record", async {
        loop {
            if let Some(cut) = ticked(w).await {
                return cut;
            }
            tokio::time::sleep(LOOK).await;
        }
    })
    .await
}

/// What one tick recorded of web's cut, if it did.
async fn ticked(w: &World) -> Option<Value> {
    w.tick().await.lines.into_iter().find(|l| l["cut"] == "web")
}

/// The next try, `minutes` after the one before and no sooner.
async fn tried_after(w: &World, minutes: i64) -> Value {
    w.advance(minutes - 1);
    assert_eq!(ticked(w).await, None, "not before {minutes} min passed");
    w.advance(1);
    recorded(w).await
}

#[tokio::test]
async fn a_cut_with_no_room_three_times_waits_longer_each_time_and_is_made_with_no_finding() {
    let w = World::new();
    let mut tried = cut_first(&w, "steps = [\"$TRY; test $n -gt 3 || exit 75\"]").await;
    let since = w.doctor().await["cuts_waiting"][0]["since"].clone();
    assert!(since.is_i64(), "{since}");
    for (tries, wait) in [(1, 15), (2, 30), (3, 60)] {
        assert!(tried["failed"].is_string() && tried["retries_at"].is_string(), "{tried}");
        let d = w.doctor().await;
        let waits = &d["cuts_waiting"][0];
        assert_eq!(
            (&waits["checkout"], &waits["version"], &waits["tries"], &waits["since"]),
            (&json!("web"), &json!("v0.1.0"), &json!(tries), &since),
            "{waits}"
        );
        assert_eq!(waits["next_utc"], tried["retries_at"], "{waits}");
        // Between its tries it is in no queue and in no one's way.
        assert_eq!((&d["heavy"], &d["moving"], w.app.restart_held(false)), (&json!([]), &json!([]), false));
        assert_eq!(w.finding_keys().await, Vec::<String>::new());
        let by_hand = w.app.promote("web").await.unwrap();
        assert_eq!(by_hand["why"], "nothing to promote");
        tried = tried_after(&w, wait).await;
    }
    assert_eq!((&tried["version"], &tried["failed"]), (&json!("v0.1.0"), &json!(null)), "{tried}");
    let d = w.doctor().await;
    assert_eq!((&d["cuts_waiting"], &d["findings"]), (&json!([]), &json!([])));
    assert_eq!(w.recorded("RoundStarted"), 0, "no round of the watch's");
}

/// A try whose work dir could not be removed leaves it at its path, as its steps left it: the next
/// try, at the same base, has its tree reset, not taken as it was made.
#[tokio::test]
async fn a_cut_tried_again_in_a_work_dir_that_could_not_be_removed_runs_on_a_clean_tree() {
    let w = World::new();
    // No trash to set it aside in, and a backend that removes none.
    std::fs::create_dir_all(w.data().trash().parent().unwrap()).unwrap();
    std::fs::write(w.data().trash(), "blocked").unwrap();
    w.host.programs.fault("remove-refused", true);
    let first = cut_first(&w, "steps = [\"$TRY; test $n -gt 1 || { touch stray; exit 75; }; test ! -e stray\"]").await;
    assert!(first["retries_at"].is_string(), "{first}");
    assert!(w.dir.join("worktrees/cut-web/stray").exists(), "its work dir stands as its steps left it");
    let tried = tried_after(&w, 15).await;
    assert_eq!((&tried["version"], &tried["failed"]), (&json!("v0.1.0"), &json!(null)), "{tried}");
}

/// The part that asks for the release is the `wait`: it says so the same way.
#[tokio::test]
async fn a_cut_with_no_room_past_its_bound_is_a_finding_of_its_tries_and_since_and_is_tried_on() {
    let w = World::new();
    cut_first(&w, "steps = [\"true\"]\nwait = \"$TRY; echo no Mac for run $n; test $n -gt 4 || exit 75\"").await;
    w.app.settings_set_given(Some("cut_room_bound"), Some("7200")).await.unwrap();
    let since = w.doctor().await["cuts_waiting"][0]["utc"].as_str().unwrap().to_string();
    for wait in [15, 30, 60] {
        tried_after(&w, wait).await;
        assert_eq!(w.finding_keys().await, Vec::<String>::new());
    }
    w.advance(15);
    assert_eq!(w.finding_keys().await, Vec::<String>::new(), "at the bound, not yet past it");
    w.advance(1);
    let found = w.finding("cut:web:v0.1.0").await.expect("past its bound it is a finding");
    let what = found["what"].as_str().unwrap();
    assert!(what.contains("4 tries") && what.contains(&since) && what.contains("no Mac for run 4"), "{what}");
    w.advance(44);
    let made = recorded(&w).await;
    assert_eq!((&made["version"], &made["failed"]), (&json!("v0.1.0"), &json!(null)), "{made}");
    assert_eq!(w.finding_keys().await, Vec::<String>::new());
}

/// A failure of its own between two tries with no room is still tried once more, and only once.
#[tokio::test]
async fn a_cut_that_fails_otherwise_after_no_room_is_tried_once_more_and_is_then_a_finding() {
    let w = World::new();
    cut_first(&w, "steps = [\"$TRY; test $n = 1 -o $n = 3 && exit 75; echo broken at $n; exit 7\"]").await;
    tried_after(&w, 15).await;
    assert_eq!(w.doctor().await["cuts_waiting"], json!([]), "it failed in the repo's step: it waits for no room");
    assert_eq!(w.finding_keys().await, Vec::<String>::new(), "it is tried once more");
    tried_after(&w, 15).await;
    assert_eq!(w.doctor().await["cuts_waiting"][0]["tries"], 1, "no room again, counted afresh");
    let last = tried_after(&w, 15).await;
    assert_eq!(last["retries_at"], json!(null), "{last}");
    let found = w.finding("cut:web:v0.1.0").await.expect("a finding");
    let what = found["what"].as_str().unwrap();
    assert!(what.contains("failed twice") && what.contains("broken at 2") && what.contains("broken at 4"), "{what}");
}

/// A newer promotion is cut at once, and a try of it with no room counts on from the ones before:
/// a checkout that promotes more often than the bound reaches it all the same.
#[test]
fn a_newer_promotion_is_cut_at_once_and_its_tries_with_no_room_count_on() {
    let mut l = Line::default();
    let promoted = |tip: &str, at| LineEvent::Promoted {
        tip: tip.into(),
        at,
        gated: None,
        by_hand: None,
        landed: None,
        merged: None,
    };
    let no_room = |commit: &str, at| LineEvent::CutFailed {
        version: "v0.1.0".into(),
        why: "no Mac".into(),
        commit: Some(commit.into()),
        retry_from: Some(at),
        no_room: true,
    };
    l.apply(promoted("a", 0));
    l.apply(no_room("a", 10));
    l.apply(promoted("b", 20));
    assert!(l.cut_failed.is_none(), "its cut waits for no retry");
    l.apply(no_room("b", 30));
    assert_eq!(l.no_room, Some(NoRoom { since: 10, tries: 2 }));
    assert_eq!(l.cut_retry_at(0), Some(30 + 30 * 60_000), "whatever `cut_retry` says");
}
