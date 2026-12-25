//! A gate run that was ended without a verdict (no exit code and no output,
//! a signal, `stop()`, `unqueue`, or the hold bound) is never recorded as a red
//! of its tree: the line asks for it again, up to a bound, past which it
//! becomes a finding naming how the runs ended. A gate that exits non-zero
//! (with or without output) or runs past its limit stays red as before.

use factorium::host::SessionRan;
use serde_json::json;

use crate::fixture::{CLAUDE, LOOK, STUCK, World, id, worker};

/// Ticks until `done` holds, bounded by `STUCK`.
async fn ticks_until(w: &World, what: &str, mut done: impl FnMut() -> bool) {
    tokio::time::timeout(STUCK, async {
        while !done() {
            w.tick_alone().await;
            tokio::time::sleep(LOOK).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for: {what}"));
}

/// Lands one commit on `web` whose `factorium.toml` declares `toml`, and returns
/// the landed proving tip.
async fn land_with(w: &World, toml: &str) -> String {
    w.working(CLAUDE, "a").await;
    w.done(&worker(&w.app).await, "factorium.toml", toml).await;
    ticks_until(w, "landing lands", || w.recorded("Landed") == 1).await;
    w.remote_tip("web", "proving")
}

#[tokio::test]
async fn a_promotion_gate_ended_with_no_exit_code_and_no_output_is_not_red_and_runs_again() {
    let w = World::new();
    let count = w.dir.join("slow-ran");
    let toml = format!("[gate]\nfast = \"true\"\nslow = \"echo x >> {}\"\n", count.display());
    // Queue one vanished slow-gate run before landing so it intercepts the first promotion run.
    w.host.programs.backend.run_returns.lock().unwrap().push_back(("slow".into(), SessionRan::default()));
    let tip = land_with(&w, &toml).await;

    ticks_until(&w, "ended gate noted", || w.recorded("PromotionGateEnded") == 1).await;
    assert_eq!(w.recorded("PromotionRed"), 0, "the promotion's tip is not red");

    // The line asks for the slow gate again, which now runs and promotes.
    ticks_until(&w, "retried promotion succeeds", || w.remote_tip("web", "main") == tip).await;
    assert_eq!(w.recorded("PromotionRed"), 0);
    assert_eq!(w.recorded("GateRan"), 2, "only the fast gate and the second slow gate record verdicts");
    assert_eq!(std::fs::read_to_string(&count).unwrap().lines().count(), 1, "slow gate ran once for real");
}

#[tokio::test]
async fn a_promotion_gate_that_keeps_ending_past_the_bound_is_a_finding_naming_how_the_runs_ended() {
    let w = World::new();
    // Three consecutive ended slow-gate runs with distinct causes hit the bound.
    {
        let mut q = w.host.programs.backend.run_returns.lock().unwrap();
        q.push_back(("slow".into(), SessionRan::default()));
        q.push_back(("slow".into(), SessionRan { signal: Some(libc::SIGKILL), ..SessionRan::default() }));
        q.push_back(("slow".into(), SessionRan { ended: true, ..SessionRan::default() }));
    }
    let tip = land_with(&w, "[gate]\nfast = \"true\"\nslow = \"echo slow\"\n").await;

    ticks_until(&w, "three ended runs recorded", || w.recorded("PromotionGateEnded") == 3).await;
    // Extra ticks must not ask for the gate again once past the bound.
    for _ in 0..3 {
        w.advance(1);
        w.tick_alone().await;
    }
    assert_eq!(w.recorded("PromotionGateEnded"), 3, "stopped asking past the bound");
    assert_eq!(w.recorded("PromotionRed"), 0, "never recorded red");
    assert_eq!(w.recorded("GateRan"), 1, "only the landing's fast gate has a verdict");
    assert_ne!(w.remote_tip("web", "main"), tip, "not promoted");

    let key = format!("promotion-ended:web:{tip}");
    let keys = w.finding_keys().await;
    let found = w.finding(&key).await.unwrap_or_else(|| panic!("expected {key}, got {keys:?}"));
    let what = found["what"].as_str().unwrap();
    let fix = found["fix"].as_str().unwrap();
    assert!(what.contains("the backend's run went away with no answer"), "{what}");
    assert!(what.contains("killed by signal 9 (SIGKILL)"), "{what}");
    assert!(what.contains("stopped"), "{what}");
    assert!(!fix.contains("find the landing that broke it"), "must not blame a landing: {fix}");
    assert!(!w.finding_keys().await.iter().any(|k| k.starts_with("promotion:")), "{:?}", w.finding_keys().await);

    // Once the cause is fixed, a manual promote succeeds and clears the finding.
    let promoted = w.app.promote("web").await.unwrap();
    assert_eq!(promoted["promoted"], json!("web"), "{promoted}");
    assert_eq!(w.remote_tip("web", "main"), tip);
    assert_eq!(w.finding(&key).await, None, "finding clears once promoted");
}

#[tokio::test]
async fn a_gate_exiting_non_zero_with_or_without_output_is_red_with_its_exit_code_and_past_limit_as_now() {
    // Non-zero exit with NO output is still red, and its reason holds the exit code.
    let w = World::new();
    let tip = land_with(&w, "[gate]\nfast = \"true\"\nslow = \"exit 7\"\n").await;
    ticks_until(&w, "quiet non-zero slow gate recorded red", || w.recorded("PromotionRed") == 1).await;
    assert_eq!(w.recorded("GateRan"), 2, "red slow gate records its verdict");
    assert_eq!(w.recorded("PromotionGateEnded"), 0);
    let found = w.finding(&format!("promotion:web:{tip}")).await.expect("red promotion finding");
    assert!(found["what"].as_str().unwrap().contains("exited 7"), "{found}");
    assert!(found["fix"].as_str().unwrap().contains("find the landing that broke it"), "{found}");

    // Non-zero exit WITH output on a landing fast gate holds both the exit code and the output.
    let w2 = World::new();
    w2.working(CLAUDE, "a").await;
    w2.done(&worker(&w2.app).await, "factorium.toml", "[gate]\nfast = \"echo test_failed; exit 3\"\n").await;
    let red = tokio::time::timeout(STUCK, async {
        loop {
            let t = w2.tick_alone().await;
            if let Some(r) = t.landed.iter().find_map(|l| l["red"].as_str()) {
                break r.to_string();
            }
            tokio::time::sleep(LOOK).await;
        }
    })
    .await
    .expect("red landing reported");
    assert!(red.contains("exited 3") && red.contains("test_failed"), "{red}");

    // Past its limit is red as before, not treated as an ended gate.
    let w3 = World::new();
    let tip3 = land_with(&w3, "[gate]\nfast = \"true\"\nslow = \"sleep 5\"\nslow_limit = 1\n").await;
    ticks_until(&w3, "timed out slow gate recorded red", || w3.recorded("PromotionRed") == 1).await;
    assert_eq!(w3.recorded("PromotionGateEnded"), 0);
    let found3 = w3.finding(&format!("promotion:web:{tip3}")).await.expect("timed-out promotion finding");
    assert!(found3["what"].as_str().unwrap().contains("past its limit"), "{found3}");
}

#[tokio::test]
async fn an_unqueued_promotion_gate_leaves_no_verdict_and_runs_again() {
    let w = World::new();
    let gate_dir = w.dir.join("slow-hold");
    let hold =
        format!("if [ ! -e {d}/once ]; then touch {d}/once; {h}; fi", d = gate_dir.display(), h = w.holds(&gate_dir));
    std::fs::create_dir_all(&gate_dir).unwrap();
    let tip = land_with(&w, &format!("[gate]\nfast = \"true\"\nslow = \"{hold}\"\n")).await;

    // Wait for the slow gate to start running, then unqueue it.
    tokio::time::timeout(STUCK, async {
        while !gate_dir.join("started").exists() {
            w.tick_alone().await;
            tokio::time::sleep(LOOK).await;
        }
    })
    .await
    .expect("slow gate started");
    let entry_id =
        w.heavy().await.into_iter().find(|e| e["what"] == "slow gate of web").expect("slow gate on queue")["id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
    w.run().unqueue(entry_id).await.unwrap();

    ticks_until(&w, "unqueued slow gate noted and retried", || w.remote_tip("web", "main") == tip).await;
    assert_eq!(w.recorded("PromotionGateEnded"), 1, "unqueue counted as ended");
    assert_eq!(w.recorded("PromotionRed"), 0, "unqueue is never red");
}

#[tokio::test]
async fn a_landing_gate_ended_without_a_verdict_runs_again_and_past_the_bound_is_a_finding() {
    let w = World::new();
    let wk = w.working(CLAUDE, "a").await;
    w.done(&wk, "a", "x").await;

    // First fast gate disappears with no exit code and no output -> retried and lands!
    w.host.programs.backend.run_returns.lock().unwrap().push_back(("fast".into(), SessionRan::default()));
    ticks_until(&w, "landing retried and landed", || w.recorded("Landed") == 1).await;
    assert_eq!(w.recorded("LayerEnded"), 1);
    assert_eq!(w.recorded("LayerRed"), 0);
    assert_eq!(w.recorded("GateRan"), 1, "only the successful retry records GateRan");

    // A second landing whose fast gate keeps dying hits the bound and becomes a finding.
    w.app.issue_add("web", "b", "body", false, &[]).await.unwrap();
    w.tick().await;
    let wk2 = w.worker_on("web", 2).await;
    let wid = id(&wk2);
    {
        let mut q = w.host.programs.backend.run_returns.lock().unwrap();
        for _ in 0..3 {
            q.push_back(("fast".into(), SessionRan::default()));
        }
    }
    w.done(&wk2, "b", "y").await;
    ticks_until(&w, "three ended fast gate runs", || w.recorded("LayerEnded") == 4).await;
    for _ in 0..3 {
        w.advance(1);
        w.tick_alone().await;
    }
    assert_eq!(w.recorded("LayerEnded"), 4, "stopped re-stacking past the bound");
    assert_eq!(w.recorded("LayerRed"), 0, "worker not told red");
    let keys = w.finding_keys().await;
    let key = keys
        .iter()
        .find(|k| k.starts_with(&format!("landing-ended:{wid}:")))
        .unwrap_or_else(|| panic!("expected landing-ended finding, got {keys:?}"));
    let found = w.finding(key).await.unwrap();
    let what = found["what"].as_str().unwrap();
    let fix = found["fix"].as_str().unwrap();
    assert!(what.contains("the backend's run went away with no answer"), "{what}");
    assert!(!fix.contains("find the landing that broke it"), "{fix}");
}
