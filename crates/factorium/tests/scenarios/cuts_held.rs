//! A checkout's cuts held for an issue only a person can move (`hold --cuts`). Seen 2026-12-17:
//! calcgrid's cut (no Developer ID certificate) and zhiyuanwiki's (a licensed database not on the
//! host) failed the same way at each promotion, each failure a finding and a round of the watch's
//! with nothing to do, some 30 rounds in all.

use clap::Parser;
use factorium::Answer;
use factorium_domain::issue::{Across, Blocker, IssueRef, Wait};
use serde_json::{Value, json};

use crate::cli::Cli;

use crate::fixture::{World, findings, refused, worker};

/// The checkout's cut, its second step failing.
const FAILS: &str = "[gate]\nfast = \"true\"\n\n[cut]\nsteps = [\"true\", \"exit 7\"]\n";

/// web#1 lands and web's cut fails in a step, then in its retry `cut_retry` later.
async fn failed_twice(w: &World) {
    w.checkout("web").await;
    w.kit().await;
    w.land_by_hand("web", "factorium.toml", FAILS);
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    w.tick().await;
    w.done(&worker(&w.app).await, "a", "x").await;
    assert!(w.tick().await.lines.iter().any(|l| l["cut"] == "web"), "a cut ran");
    w.advance(15);
    assert!(w.tick().await.lines.iter().any(|l| l["cut"] == "web"), "its retry ran");
}

/// `factorium hold web <args>`, as the owner runs it.
async fn hold(w: &World, args: &[&str]) -> Answer {
    let line = ["factorium", "hold", "web"].iter().chain(args);
    Box::pin(Cli::try_parse_from(line).unwrap().command.answer(&w.app, &factorium::Caller::Owner)).await
}

fn cut_findings(d: &Value) -> Vec<&Value> {
    let key = |f: &&Value| f["key"].as_str().is_some_and(|k| k.starts_with("cut:") || k.starts_with("uncut:"));
    findings(d).iter().filter(key).collect()
}

#[tokio::test]
async fn cuts_held_for_an_issue_a_person_moves_start_none_and_open_no_round_until_it_closes() {
    let w = World::new();
    failed_twice(&w).await;
    // Before cuts are held, the failed cut is a finding whose fix names the hold and opens a round.
    let found = w.finding("cut:web:v0.1.0").await.expect("a finding");
    let fix = found["fix"].as_str().unwrap();
    assert!(fix.contains("factorium hold web --cuts --by <issue> --why"), "{fix}");
    w.watch_session(false);
    w.advance(5);
    let look = w.tick().await.watch.unwrap();
    assert_eq!(look["round"]["episode"], "cut:web:v0.1.0", "{look}");

    w.app.issue_add("web", "No Developer ID on this host", "body", true, &[]).await.unwrap();
    w.app.issue_add("web", "b", "body", false, &[]).await.unwrap();
    let why = "no Developer ID certificate on this host";
    // Only for an issue that waits for a person: a ready one would release it at the next tick.
    assert!(Cli::try_parse_from(["factorium", "hold", "web", "--cuts"]).is_err(), "--cuts names --by or --release");
    refused(hold(&w, &["--cuts", "--by", "web#3", "--why", why]).await, "not_waiting");
    let held = hold(&w, &["--cuts", "--by", "web#2", "--why", why]).await.unwrap();
    assert_eq!(
        (&held["cuts"]["on"], &held["cuts"]["why"], &held["held"]),
        (&json!("web#2"), &json!(why), &json!(null))
    );

    let d = w.doctor().await;
    assert_eq!((&d["cuts_held"][0]["checkout"], &d["cuts_held"][0]["on"]), (&json!("web"), &json!("web#2")), "{d}");
    assert!(cut_findings(&d).is_empty(), "{d}");

    // Its landings and promotions go on; no cut starts, past the cut bound too, and no round opens.
    w.advance(1);
    w.watch_session(false);
    w.tick().await;
    w.done(&worker(&w.app).await, "b", "y").await;
    let t = w.tick().await;
    assert!(!t.lines.iter().any(|l| l["cut"] == "web"), "{:?}", t.lines);
    assert_eq!(w.remote_tip("web", "main"), w.remote_tip("web", "proving"), "web#3 is promoted");
    w.advance(24 * 60);
    for _ in 0..4 {
        w.advance(5);
        let t = w.tick().await;
        assert!(!t.lines.iter().any(|l| l["cut"] == "web"), "{:?}", t.lines);
        assert_eq!(t.watch.unwrap()["round"], json!(null), "no round");
    }
    assert!(cut_findings(&w.doctor().await).is_empty(), "{:?}", w.findings().await);

    // An issue that waits for web#3's cut names the issue the cuts are held for.
    let cut = Blocker::Across(Across { checkout: "web".into(), number: 3, cut: true, why: None });
    w.app.issue_add("web", "c", "body", false, &[Wait::new(cut, "needs b installed")]).await.unwrap();
    let shown = w.app.issue_show("web", 4).await.unwrap();
    let held = shown["waits"][0]["held"].as_str().unwrap_or_default();
    assert!(held.contains("web#2") && held.contains(why), "{shown}");
    // A wait for an issue's landing, not its cut, names no hold.
    let landing = Blocker::Across(Across { checkout: "web".into(), number: 2, cut: false, why: None });
    w.app.issue_add("web", "d", "body", false, &[Wait::new(landing, "needs the certificate")]).await.unwrap();
    let shown = w.app.issue_show("web", 5).await.unwrap();
    assert_eq!(shown["waits"][0].get("held"), None, "{shown}");
    // A goal over what waits for the held cut says why it does not move.
    w.app.goal_add("b installed", "b, installed", &["web#3".parse().unwrap()]).await.unwrap();
    let g = w.run().goal_show(1).await.unwrap();
    assert!(g["stuck"][0]["why"].as_str().is_some_and(|s| s.contains("web#2")), "{g}");

    // The issue closed, the next tick owes the cut again, and it starts.
    w.app.issue_close("web", 2, "the certificate is installed").await.unwrap();
    let t = w.tick().await;
    assert!(t.lines.iter().any(|l| l["cuts_released"] == true), "{:?}", t.lines);
    assert!(t.lines.iter().any(|l| l["cut"] == "web"), "the cut starts: {:?}", t.lines);
    assert_eq!(w.doctor().await["cuts_held"], json!([]));
}

/// The episode of the round the next look has running, the watch's session at rest.
async fn round(w: &World) -> Value {
    w.watch_session(false);
    w.advance(5);
    w.tick().await.watch.unwrap()["round"]["episode"].clone()
}

/// Seen 2026-12-22: a goal that waited only for a cut held for a person's issue got round after
/// round the watch could clear nothing in.
#[tokio::test]
async fn a_goal_stuck_only_on_cuts_held_for_a_person_opens_no_round_and_the_owner_is_told() {
    let w = World::new();
    failed_twice(&w).await;
    w.owner_set().await;
    w.app.issue_add("web", "No Developer ID on this host", "body", true, &[]).await.unwrap();
    let cut = Blocker::Across(Across { checkout: "web".into(), number: 1, cut: true, why: None });
    w.app.issue_add("web", "uses a", "body", false, &[Wait::new(cut, "needs a installed")]).await.unwrap();
    let parts = ["web#1", "web#3"].map(|p| p.parse().unwrap());
    w.app.goal_add("a installed", "a, installed", &parts).await.unwrap();

    // Held for nobody, the failed cut is the watch's.
    let found = w.finding("goal:1").await.unwrap();
    assert_eq!(found.get("quiet"), None, "{found}");
    assert_eq!(round(&w).await, "cut:web:v0.1.0");
    w.app.watch_report("No certificate.", None).await.unwrap();
    assert_eq!(round(&w).await, "goal:1", "a cut that failed with no hold");
    w.app.watch_report("Held its cuts for web#2.", None).await.unwrap();

    hold(&w, &["--cuts", "--by", "web#2", "--why", "no certificate"]).await.unwrap();
    let g = w.run().goal_show(1).await.unwrap();
    for s in g["stuck"].as_array().unwrap() {
        let held = &s["cause"]["cut_held"];
        assert_eq!((&held["checkout"], &held["on"]), (&json!("web"), &json!("web#2")), "{g}");
    }
    assert_eq!(w.finding("goal:1").await.unwrap()["quiet"], true, "a person's to clear");
    for _ in 0..50 {
        assert_eq!(round(&w).await, json!(null), "no round while its cuts are held");
    }
    let told: Vec<String> = w.cards().iter().map(|(_, c)| c.to_string()).filter(|c| c.contains("没有进展")).collect();
    assert_eq!(told.len(), 1, "the owner is told once: {told:?}");
    assert!(told[0].contains("web 的新版本在等 web#2，它在等你决定（no certificate）"), "{told:?}");

    // A wait for web#1's landing alone is met even while its cut is held.
    let on = |number| Blocker::Across(Across { checkout: "web".into(), number, cut: false, why: None });
    w.app.issue_add("web", "its size", "body", false, &[Wait::new(on(1), "needs a landed")]).await.unwrap();
    let g = w.app.goal_put(1, &["web#4".parse().unwrap()]).await.unwrap();
    let stuck: Vec<_> = g["stuck"].as_array().unwrap().iter().map(|s| &s["issue"]).collect();
    assert_eq!(stuck, ["web#1", "web#3"], "{g}");

    // One more of its issues stuck for a cause the watch can clear: rounds again.
    w.app.issue_add("web", "its weight", "body", false, &[Wait::new(on(4), "needs it")]).await.unwrap();
    w.app.issue_block("web", 4, on(5), Some("needs it"), false).await.unwrap();
    assert_eq!(w.finding("goal:1").await.unwrap().get("quiet"), None);
    round(&w).await;
    assert_eq!(round(&w).await, "goal:1", "web#4 is the watch's");
    w.app.watch_report("Took web#4 out.", None).await.unwrap();
    w.app.goal_take(1, &[IssueRef::new("web", 4)]).await.unwrap();
    assert_eq!(round(&w).await, json!(null));

    // The issue readied, the cut is tried again, and fails for good: the watch's again.
    w.app.issue_ready("web", 2).await.unwrap();
    let mut rounds = Vec::new();
    for _ in 0..8 {
        let r = round(&w).await;
        if r != json!(null) {
            w.app.watch_report("Looked.", None).await.unwrap();
        }
        rounds.push(r);
    }
    assert!(rounds.contains(&json!("goal:1")), "{rounds:?}");
}
