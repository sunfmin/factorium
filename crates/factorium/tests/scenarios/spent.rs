//! Where a checkout's issues spent their time, read from
//! each attempt's steps: the parts its time is cut into, the reds and the
//! files that conflicted.

use crate::fixture::WorkerCommands;
use factorium::host::Host;
use factorium_domain::settings::Resource;
use factorium_domain::when::Since;
use serde_json::{Value, json};

use crate::fixture::{CLAUDE, LOOK, STUCK, World, id};

const MIN: i64 = 60_000;

#[tokio::test]
async fn two_issues_one_green_after_a_wait_one_red_twice_on_a_conflict_answer_each_part_by_the_clock() {
    let w = World::new();
    w.two_at_work().await;
    let start = w.app_now();
    let (one, two) = (w.worker_on("web", 1).await, w.worker_on("web", 2).await);
    for wk in [&one, &two] {
        w.claude_session(wk["worktree"].as_str().unwrap(), false, (start / 1000) as u64);
    }
    w.push_by_hand("web", "proving", "README", "theirs\n");
    w.app.worker_waiting(id(&one), "a download", 60 * MIN).await.unwrap();
    w.advance(4);
    w.done(&one, "one.txt", "x\n").await;
    w.advance(2);
    let landed = w.tick().await.landed;
    assert!(landed.iter().any(|l| l["landed"] == "web#1"), "{landed:?}");
    // #2 red on README at 9, and again at 12.
    w.done(&two, "README", "mine\n").await;
    w.advance(3);
    w.tick().await;
    w.advance(1);
    w.done(&two, "README", "mine again\n").await;
    w.advance(2);
    w.tick().await;
    w.advance(1);

    let before = w.stored();
    let s = w.app.spent_of(Some("web"), None, None).await.unwrap();
    assert_eq!(w.stored(), before, "spent stores nothing");
    let row = |n: u64| s["issues"].as_array().unwrap().iter().find(|r| r["number"] == n).cloned().unwrap();
    let (r1, r2) = (row(1), row(2));
    assert_eq!(r1["split"]["waits"], json!({ "ms": 4 * MIN, "by": { "a download": 4 * MIN } }), "{r1}");
    assert_eq!(r1["split"]["landing"]["green"], 2 * MIN, "{r1}");
    assert_eq!(r2["split"]["landing"]["red"], json!({ "ms": 5 * MIN, "by": { "no_merge": 5 * MIN } }), "{r2}");
    assert_eq!(r2["reds"]["by_kind"], json!({ "no_merge": 2 }), "{r2}");
    for r in [&r1, &r2] {
        let sp = &r["split"];
        let parts: i64 = ["heavy_queued", "heavy_ran", "landing", "waits", "parks"].iter().map(|k| ms(&sp[k])).sum();
        assert_eq!(parts + sp["rest"].as_i64().unwrap(), r["ms"].as_i64().unwrap(), "the parts sum to its time: {r}");
    }
    assert_eq!(r2["ms"], w.app_now() - start, "#2 still works: to now");
    assert_eq!(s["reds"]["files"], json!([{ "file": "README", "landings": 2 }]), "{s}");
    let t = &s["totals"];
    assert_eq!((t["issues"].clone(), t["attempts"].clone()), (json!(2), json!(2)), "{t}");
    assert_eq!(t["tokens"], json!({ "in": 30, "out": 22 }), "both sessions' tokens: {t}");
    assert_eq!(t["wall_ms"], 6 * MIN, "first start to #1's landing: {t}");
    assert_eq!(s["split"]["landing"]["ms"], 7 * MIN, "{s}");

    // One issue, and the time since #2's first `done` alone.
    let one_only = w.app.spent_of(Some("web"), Some((2, 2)), Some(Since::At(start + 6 * MIN))).await.unwrap();
    assert_eq!(one_only["totals"]["ms"], 7 * MIN, "{one_only}");
    assert_eq!(one_only["split"]["landing"]["red"]["ms"], 5 * MIN, "{one_only}");
    // Since 10: #1 ended before it, and #2's first red came before it.
    let late = w.app.spent_of(Some("web"), None, Some(Since::At(start + 10 * MIN))).await.unwrap();
    assert_eq!((late["totals"]["issues"].clone(), late["reds"]["count"].clone()), (json!(1), json!(1)), "{late}");
    assert_eq!(late["totals"]["wall_ms"], Value::Null, "nothing landed since: {late}");
    let no = w.app.spent_of(Some("web"), Some((9, 9)), None).await.unwrap_err();
    assert_eq!(no.code, "no_issue", "{no:?}");

    // Every checkout, the last 13 minutes: a row each, its numbers its own answer's.
    w.checkout("api").await;
    let all = w.app.spent_of(None, None, Some(Since::Ago(13 * MIN))).await.unwrap();
    assert_eq!(all["since"], start, "{all}");
    let rows = all["checkouts"].as_array().unwrap();
    let web = rows.iter().find(|r| r["checkout"] == "web").unwrap();
    let mut own = w.app.spent_of(Some("web"), None, Some(Since::At(start))).await.unwrap()["landings"].clone();
    own["checkout"] = json!("web");
    assert_eq!(web, &own, "{all}");
    assert_eq!(web["issues_landed"], 1, "{web}");
    assert_eq!((web["reds"].clone(), web["reds_by_kind"].clone()), (json!(2), json!({ "no_merge": 2 })), "{web}");
    assert_eq!((web["to_land_median_ms"].clone(), web["to_land_max_ms"].clone()), (json!(2 * MIN), json!(2 * MIN)));
    assert_eq!(web["heavy_queued_ms"], s["split"]["heavy_queued"]["ms"], "{web}");
    let issue_ms: Vec<i64> = s["issues"].as_array().unwrap().iter().map(|r| r["ms"].as_i64().unwrap()).collect();
    assert_eq!(web["issue_median_ms"], (issue_ms[0] + issue_ms[1]) / 2, "the mean of the middle two: {web}");
    let api = rows.iter().find(|r| r["checkout"] == "api").unwrap();
    assert_eq!(api["issues_landed"], 0, "{api}");
    assert_eq!(api["to_land_median_ms"], Value::Null, "nothing landed: {api}");
}

#[tokio::test]
async fn a_worker_gate_queued_behind_another_run_is_a_gate_s_wait() {
    let w = World::new();
    w.gate_after_wait(5).await;

    let queued = w.app.spent_of(Some("web"), Some((1, 1)), None).await.unwrap()["split"]["heavy_queued"].clone();
    let by = queued["by"].as_object().unwrap();
    assert_eq!(by.keys().collect::<Vec<_>>(), ["gate"], "{queued}");
    assert!(ms(&queued) >= 5 * MIN, "it waited out the other's run: {queued}");

    let shown = w.app.issue_show_steps("web", 1).await.unwrap();
    assert_eq!(shown["spent"]["attempts"][0]["attempt"], 1, "{shown}");
    let heavy = shown["spent"]["attempts"][0]["steps"]["heavy"].clone();
    let [run] = heavy.as_array().unwrap().as_slice() else { panic!("the other's run is not its own: {heavy}") };
    assert_eq!(run["what"], "fast gate of web#1");
    assert_eq!(run["outcome"], "green");
    let at = |k: &str| run[k].as_i64().unwrap_or_else(|| panic!("{k} in {run}"));
    let (asked, started, ended) = (at("asked_at"), at("started_at"), at("ended_at"));
    assert!(at("queued_ms") >= 5 * MIN, "it waited out the other's run: {run}");
    assert_eq!(at("queued_ms"), started - asked, "{run}");
    assert_eq!(at("ran_ms"), ended - started, "its run, apart from its wait: {run}");
}

#[tokio::test]
async fn a_hold_then_a_command_by_hand_then_a_park_are_each_its_own_part() {
    let w = World::new();
    let wk = w.working(CLAUDE, "a").await;
    let name = "PHONE".to_string();
    w.app.resource_declare(&name, Some(Resource { slots: 1, ..Resource::default() }), false).await.unwrap();
    // Held for 2.
    w.app.worker_hold(id(&wk), std::slice::from_ref(&name), 60 * MIN, None).await.unwrap();
    w.advance(2);
    w.app.worker_release(id(&wk), &name).await.unwrap();
    // A command by hand runs for 3.
    let dir = w.dir.join("by-hand");
    let line = w.holds(&dir);
    let ran = async {
        while !dir.join("started").exists() {
            tokio::time::sleep(LOOK).await;
        }
        w.advance(3);
        std::fs::write(dir.join("release"), "").unwrap();
    };
    let (ran, ()) =
        tokio::time::timeout(STUCK, async { tokio::join!(w.app.worker_exclusive(Some(id(&wk)), &w.dir, &line), ran) })
            .await
            .expect("the command runs");
    assert_eq!(ran.unwrap()["ok"], true);
    // Parked behind #2 for 4, to now.
    w.app.issue_add("web", "b", "body", false, &[]).await.unwrap();
    w.app.issue_block("web", 1, 2, Some("needs b's parser"), false).await.unwrap();
    w.advance(4);

    let split = w.app.spent_of(Some("web"), Some((1, 1)), None).await.unwrap()["split"].clone();
    assert_eq!(
        split["heavy_ran"],
        json!({ "ms": 5 * MIN, "by": { "hold": 2 * MIN, "exclusive": 3 * MIN } }),
        "{split}"
    );
    assert_eq!(
        split["parks"],
        json!({ "ms": 4 * MIN, "by": { "waits for #2: needs b's parser": 4 * MIN } }),
        "{split}"
    );
}

#[tokio::test]
async fn a_landing_still_open_is_neither_green_nor_red() {
    let w = World::new();
    let start = w.app_now();
    let wk = w.working(CLAUDE, "a").await;
    assert_eq!((wk["started_at"].clone(), wk["since"].clone()), (json!(start), json!(start)));

    w.advance(5);
    w.done(&wk, "a", "x").await;
    let landing_wk = w.worker_on("web", 1).await;
    assert_eq!(landing_wk["status"], "landing");
    assert_eq!(landing_wk["since"], json!(start + 5 * MIN));
    assert_eq!(landing_wk["started_at"], json!(start), "the start stays put");
    w.advance(2);

    let landing = w.app.spent_of(Some("web"), Some((1, 1)), None).await.unwrap()["split"]["landing"].clone();
    assert_eq!(
        landing,
        json!({ "ms": 2 * MIN, "green": 0, "red": { "ms": 0, "by": {} }, "other": 2 * MIN }),
        "{landing}"
    );
}

/// The ms of a part.
fn ms(v: &Value) -> i64 {
    v["ms"].as_i64().unwrap_or_else(|| panic!("ms in {v}"))
}

/// An ended attempt's tokens are recorded once, as it ends, landed or
/// finished without a landing: `spent` answers them from that record, its
/// session files gone.
#[tokio::test]
async fn an_ended_attempt_s_tokens_are_read_from_its_record_not_its_session_files() {
    let w = World::new();
    w.two_at_work().await;
    let start = w.app_now();
    let (one, two) = (w.worker_on("web", 1).await, w.worker_on("web", 2).await);
    for wk in [&one, &two] {
        w.claude_session(wk["worktree"].as_str().unwrap(), false, (start / 1000) as u64);
    }
    w.advance(2);
    w.done(&one, "one.txt", "x\n").await;
    w.app.worker_done(id(&two), Some("measured: 3 runs")).await.unwrap();
    w.advance(1);
    let t = w.tick().await;
    assert_eq!((t.landed.len(), t.finished.len()), (1, 1), "{:?} {:?}", t.landed, t.finished);
    std::fs::remove_dir_all(w.host.home().join(".claude/projects")).unwrap();

    let s = w.app.spent_of(Some("web"), None, Some(Since::Ago(7 * 24 * 60 * MIN))).await.unwrap();
    for r in s["issues"].as_array().unwrap() {
        assert_eq!(r["tokens"], json!({ "in": 15, "out": 11 }), "{r}");
    }
    assert_eq!(s["totals"]["tokens"], json!({ "in": 30, "out": 22 }), "{s}");
}
