//! An engine at its limit (factorium#223): agy's quota screen parks its
//! worker until the reset its screen gives, what is for it held, with no
//! finding and no round meanwhile; at the reset the first tick sends it back
//! with what was held. No worker starts on the spent harness before then.

use serde_json::{Value, json};

use crate::fixture::{CLAUDE, World, finding_keys, id, worktree};

/// agy's quota, as it shows it, with its error's id `n`.
fn quota(n: u32) -> [String; 3] {
    [
        "⚠ Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 2h50m4s."
            .into(),
        format!("Error ID: baec577a-{n}"),
        String::new(),
    ]
}

/// How long agy's quota above says it has to its reset, ms.
const RESETS_IN: i64 = (2 * 3600 + 50 * 60 + 4) * 1000;

/// Shows agy's quota on the worker's screen.
fn spent(w: &World, wk: &Value, n: u32) {
    let lines = quota(n);
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    w.set_screen(wk["terminal"].as_str().unwrap(), &lines);
}

/// The messages typed at the worker's session.
fn sent(w: &World, wk: &Value) -> Vec<String> {
    w.terminal(wk["terminal"].as_str().unwrap()).sent
}

#[tokio::test]
async fn an_agy_worker_at_its_quota_is_parked_until_the_reset_and_then_sent_back_with_what_was_held() {
    let w = World::new();
    w.checkout("web").await;
    w.kit_of(&["agy=agy"]).await;
    w.app.kit_pin("web", Some("agy")).await.unwrap();
    w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
    w.tick().await;
    let wk = crate::fixture::worker(&w.app).await;
    // Its turn ended at the quota; the watch's session is idle.
    w.set_busy(wk["terminal"].as_str().unwrap(), false, false);
    w.watch_session(false);
    let tree = worktree(&wk);
    w.commit(&tree, "RED", "x");
    w.app.worker_done(id(&wk), None).await.unwrap();
    let typed = sent(&w, &wk).len();
    spent(&w, &wk, 1);

    let until = w.app_now() + RESETS_IN;
    let t = w.tick().await;
    assert!(t.landed[0]["red"].as_str().unwrap().contains("fast gate is red"), "{t:?}");
    assert_eq!(t.seen, [json!({ "worker": wk["worker"], "limited": until, "said": quota(1)[..2].join(" ") })]);
    assert_eq!(sent(&w, &wk).len(), typed, "nothing is typed at a spent engine");
    let outbox = w.app.outbox_of(Some(id(&wk))).await.unwrap();
    let red = outbox["messages"].as_array().unwrap().last().unwrap().clone();
    assert!(red["text"].as_str().unwrap().contains("landing was red"), "{red}");
    assert_eq!((red["outcome"]["outcome"].clone(), red["outcome"]["until"].clone()), (json!("held"), json!(until)));
    let row = crate::fixture::worker(&w.app).await;
    assert_eq!(row["status"], "waiting");
    crate::fixture::refused(w.app.worker_waiting(id(&wk), "a build", 60_000).await, "waiting");
    // Its record: parked on its limit until the reset; the red held, never reached.
    let steps = w.app.issue_show_steps("web", 1).await.unwrap()["spent"]["attempts"][0]["steps"].clone();
    assert_eq!(steps["parks"][0]["until"], json!(until), "{steps}");
    let told = &steps["landings"][0]["red"]["told"];
    assert_eq!((told["delivery"].clone(), told["reached_at"].clone()), (json!("held"), json!(null)), "{steps}");

    // Parked: no finding, no round, its reset in doctor; the pinned
    // checkout starts no new worker on the spent harness.
    w.app.issue_add("web", "two", "body", false, &[]).await.unwrap();
    w.advance(170);
    let t = w.tick().await;
    assert!(t.started.is_none(), "{t:?}");
    assert!(t.held.as_deref().unwrap().contains("stablehand picks none until"), "{t:?}");
    let d = w.app.doctor().await.unwrap();
    let key = format!("worker:{}", wk["worker"].as_str().unwrap());
    assert!(!finding_keys(&d).contains(&key), "{d}");
    assert_eq!(
        (d["limited"][0]["worker"].clone(), d["limited"][0]["until"].clone()),
        (wk["worker"].clone(), json!(until))
    );
    assert_eq!(w.app.watch_next().await.unwrap()["round"], json!(null), "no round for it");

    // A word for it meanwhile is held too, and a comment on its issue.
    let told = w.app.watch_tell(id(&wk), "go on", false).await.unwrap();
    assert_eq!((told["delivery"].clone(), sent(&w, &wk).len()), (json!("held"), typed), "{told}");
    assert!(told["missed"].as_str().unwrap().contains("at its limit"), "{told}");
    let shown = w.app.issue_comment("web", 1, "use v2").await.unwrap();
    assert_eq!(shown["delivery"], "held", "{shown}");

    // At the reset, to the ms, back to work: what was held first, then the
    // word of the reset.
    w.clock.advance(until - w.app_now());
    let t = w.tick().await;
    assert_eq!(t.resumed.len(), 1, "{t:?}");
    assert_eq!(t.resumed[0]["resumed"], true, "{t:?}");
    assert!(t.started.is_some(), "the harness is free again: {t:?}");
    assert_eq!(w.worker_on("web", 1).await["status"], "working");
    let now_typed = sent(&w, &wk);
    let [red, word, comment, reset] = &now_typed[now_typed.len() - 4..] else { unreachable!() };
    assert!(red.contains("landing was red") && word.contains("go on"), "{now_typed:?}");
    assert!(comment.ends_with("use v2"), "{now_typed:?}");
    assert!(reset.contains("limit reset"), "{now_typed:?}");
    assert_eq!(w.app.doctor().await.unwrap()["limited"], json!([]));

    // Its old quota, still on its screen, is no new limit; a new one is.
    let t = w.tick().await;
    assert!(t.seen.is_empty(), "{t:?}");
    assert_eq!(w.worker_on("web", 1).await["status"], "working");
    spent(&w, &wk, 2);
    let t = w.tick().await;
    assert_eq!(t.seen[0]["limited"], w.app_now() + RESETS_IN, "{t:?}");
}

#[tokio::test]
async fn a_checkout_not_pinned_starts_its_next_worker_on_another_harness_while_agy_is_spent() {
    let w = World::new();
    w.checkout("web").await;
    w.kit_of(&["agy=agy", CLAUDE]).await;
    w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
    w.tick().await;
    let wk = crate::fixture::worker(&w.app).await;
    assert!(w.terminal(wk["terminal"].as_str().unwrap()).line.contains("agy"));
    spent(&w, &wk, 1);
    assert!(w.tick().await.seen[0]["limited"].is_i64());
    w.app.issue_add("web", "two", "body", false, &[]).await.unwrap();
    let t = w.tick().await;
    assert_eq!(t.started.unwrap()["harness"], "claude-code");
}

#[tokio::test]
async fn a_worker_its_reset_does_not_reach_is_the_watch_s() {
    let w = World::new();
    let wk = w.working("agy=agy", "t").await;
    spent(&w, &wk, 1);
    w.tick().await;
    let key = format!("worker:{}", wk["worker"].as_str().unwrap());
    assert!(!finding_keys(&w.app.doctor().await.unwrap()).contains(&key));
    w.host.programs.fault("send-refused", true);
    w.advance(171);
    let t = w.tick().await;
    assert!(t.resumed[0]["refused"].is_string(), "{t:?}");
    assert_eq!(w.worker_on("web", 1).await["status"], "waiting");
    assert!(finding_keys(&w.app.doctor().await.unwrap()).contains(&key), "no longer parked: the watch's");
}

/// agy takes a message, starts a turn and ends it at once on its quota
/// (factorium#223, round 115): `submitted` is no proof it read it. What it
/// took just before its limit is first seen is held again, and typed at the
/// reset; what it took long before is not.
#[tokio::test]
async fn a_word_submitted_just_before_the_quota_showed_is_typed_again_at_the_reset() {
    let w = World::new();
    let wk = w.working("agy=agy", "t").await;
    let tell = |text: &'static str| w.app.watch_tell(id(&wk), text, false);
    assert_eq!(tell("old word").await.unwrap()["delivery"], "submitted");
    w.advance(9);
    assert_eq!(tell("new word").await.unwrap()["delivery"], "submitted");
    // Seen five minutes after it took the new word, fourteen after the old.
    w.advance(5);
    spent(&w, &wk, 1);
    w.tick().await;
    let outbox = w.app.outbox_of(Some(id(&wk))).await.unwrap();
    let outcomes: Vec<Value> =
        outbox["messages"].as_array().unwrap().iter().map(|m| m["outcome"]["outcome"].clone()).collect();
    assert_eq!(outcomes[outcomes.len() - 2..], [json!("submitted"), json!("held")], "{outbox}");
    w.advance(171);
    assert_eq!(w.tick().await.resumed[0]["resumed"], true);
    let typed = sent(&w, &wk);
    let [again, reset] = &typed[typed.len() - 2..] else { unreachable!() };
    assert!(again.ends_with("new word") && reset.contains("limit reset"), "{typed:?}");
    assert_eq!(typed.iter().filter(|t| t.ends_with("old word")).count(), 1, "{typed:?}");
}

/// agy's quota as five horizon-labs workers' screens showed it
/// (factorium#232), wrapped at the terminal's width, its reset given or not.
fn wrapped_quota(resets: bool) -> Vec<&'static str> {
    let limits = if resets { "limits. Resets in 2h50m4s." } else { "limits." };
    vec![
        "⚠ Individual quota reached. Please upgrade your subscription to increase your",
        limits,
        "Error ID: baec577a-f31f-4b6e-8719-29962abbe30f-121",
        "────────────────────────────────────────",
        ">",
        "? for shortcuts                                     auto · Gemini 4 Neon · high",
    ]
}

/// A worker already waiting for the watch when its screen shows agy's
/// quota (factorium#232: hung, or a word that did not reach it, both the
/// spent engine's doing) is parked until the reset all the same: limited in
/// doctor, no finding, and back at work on the first tick past the reset.
#[tokio::test]
async fn a_worker_waiting_for_the_watch_at_agy_s_quota_is_parked_until_the_reset() {
    let w = World::new();
    let wk = w.working("agy=agy", "t").await;
    w.app.worker_escalate(id(&wk), "hung").await.unwrap();
    let key = format!("worker:{}", wk["worker"].as_str().unwrap());
    assert!(finding_keys(&w.app.doctor().await.unwrap()).contains(&key));
    w.set_screen(wk["terminal"].as_str().unwrap(), &wrapped_quota(true));

    let until = w.app_now() + RESETS_IN;
    let t = w.tick().await;
    assert_eq!(t.seen[0]["limited"], json!(until), "{t:?}");
    let d = w.app.doctor().await.unwrap();
    assert!(!finding_keys(&d).contains(&key), "{d}");
    assert_eq!(
        (d["limited"][0]["worker"].clone(), d["limited"][0]["until"].clone()),
        (wk["worker"].clone(), json!(until))
    );

    w.clock.advance(until - w.app_now() - 1);
    assert!(w.tick().await.resumed.is_empty(), "not before the reset");
    w.clock.advance(1);
    assert_eq!(w.tick().await.resumed[0]["resumed"], true);
    assert_eq!(w.worker_on("web", 1).await["status"], "working");
    assert_eq!(w.app.doctor().await.unwrap()["limited"], json!([]));
}

/// agy's quota with no reset says its account is used up (docs/adr/0009-accounts-are-stablehands.md): the
/// worker ends, its issue to start again, and agy on the host's own login
/// starts no worker for an hour; no finding meanwhile.
#[tokio::test]
async fn agy_s_quota_with_no_reset_ends_its_worker_and_rests_its_account_until_stablehand_reads_it() {
    let w = World::new();
    let wk = w.working("agy=agy", "t").await;
    w.set_screen(wk["terminal"].as_str().unwrap(), &wrapped_quota(false));
    let t = w.tick().await;
    assert_eq!(t.seen[0]["ended"], "quota", "{t:?}");
    assert!(t.started.is_none(), "agy rests: {t:?}");
    let key = format!("worker:{}", wk["worker"].as_str().unwrap());
    assert!(!finding_keys(&w.app.doctor().await.unwrap()).contains(&key));
    w.advance(60);
    assert!(w.tick().await.started.is_none(), "until stablehand reads it again");
    w.host.programs.stablehand.lock().unwrap().read("agy");
    assert_eq!(w.tick().await.started.unwrap()["issue"], "web#1");
}

/// A reset named by its time of day alone is the next time the host's clock
/// reads it: later today, else tomorrow; now itself is not yet past.
#[test]
fn a_reset_at_a_time_of_day_alone_is_its_next_on_the_host_s_clock() {
    use factorium_domain::when::next_wall;
    const H: i64 = 3_600_000;
    let tokyo = 9 * 3600;
    // 2026-01-01 00:00 UTC, 09:00 in Tokyo.
    let now = 1_767_225_600_000;
    assert_eq!(next_wall(now, tokyo, None, 15 * 60), Some(now + 6 * H), "15:00 later today");
    assert_eq!(next_wall(now, tokyo, None, 8 * 60), Some(now + 23 * H), "08:00 tomorrow");
    assert_eq!(next_wall(now, tokyo, None, 9 * 60), Some(now), "09:00 is now");
}

/// Claude Code's usage limit as one status line, as two tide-xcode workers
/// met it at 04:56 on 2026-12-18: its worker is parked on
/// its engine's limit until the 06:50 it names on the host's clock, never
/// found silent meanwhile, and once its line says the limit reset it is
/// working again, nothing typed at it: it goes on by itself.
#[tokio::test]
async fn a_claude_code_worker_at_its_usage_limit_line_is_parked_until_its_reset_and_goes_on_by_itself() {
    let w = World::tokyo();
    // The world's clock reads 17:00 +09:00: on to 04:56 the next morning.
    w.advance(11 * 60 + 56);
    let wk = w.working(CLAUDE, "t").await;
    let (terminal, tree) = (wk["terminal"].as_str().unwrap(), wk["worktree"].as_str().unwrap());
    let reached = "∷ Usage limit reached · set to continue automatically at 6:50am";
    w.set_busy(terminal, false, false);
    w.claude_session(tree, false, (w.app_now() / 1000) as u64);
    w.set_screen(terminal, &[reached, "", "✻ Cooked for 54s · done 4:56 AM", ""]);
    let typed = sent(&w, &wk).len();

    let until = w.app_now() + (60 + 54) * 60_000;
    let t = w.tick().await;
    assert_eq!(t.seen, [json!({ "worker": wk["worker"], "limited": until, "said": reached })], "{t:?}");
    let steps = w.app.issue_show_steps("web", 1).await.unwrap()["spent"]["attempts"][0]["steps"].clone();
    assert_eq!(steps["parks"][0]["until"], json!(until), "{steps}");

    // Past the silence bound, still parked: no finding, no round.
    w.advance(60);
    let t = w.tick().await;
    assert!(t.seen.is_empty() && t.resumed.is_empty(), "{t:?}");
    assert_eq!(crate::fixture::worker(&w.app).await["status"], "waiting");
    let key = format!("worker:{}", wk["worker"].as_str().unwrap());
    assert!(!finding_keys(&w.app.doctor().await.unwrap()).contains(&key));
    assert_eq!(w.app.watch_next().await.unwrap()["round"], json!(null), "no round for it");

    // At 06:50 its line says the limit reset and it works on: working, nothing typed.
    w.clock.advance(until - w.app_now());
    w.claude_session(tree, true, (w.app_now() / 1000) as u64);
    w.set_screen(terminal, &[reached, "", "∷ Usage limit reset · Continuing automatically", ""]);
    let t = w.tick().await;
    assert_eq!(t.resumed, [json!({ "worker": wk["worker"], "resumed": true, "typed": false })], "{t:?}");
    assert_eq!(crate::fixture::worker(&w.app).await["status"], "working");
    assert_eq!(sent(&w, &wk).len(), typed, "nothing is typed at it");
    let t = w.tick().await;
    assert!(t.seen.is_empty(), "its old line is no new limit: {t:?}");
}

/// A Claude Code worker paused at its usage-limit line goes on at the reset
/// its line named, to the ms, though its screen still shows that line; and
/// that line, still there, is no new limit.
#[tokio::test]
async fn a_claude_code_worker_paused_at_its_limit_line_goes_on_at_its_reset_though_its_line_is_still_shown() {
    let w = World::tokyo();
    w.advance(11 * 60 + 56);
    let wk = w.working(CLAUDE, "t").await;
    let (terminal, tree) = (wk["terminal"].as_str().unwrap(), wk["worktree"].as_str().unwrap());
    let reached = "∷ Usage limit reached · set to continue automatically at 6:50am";
    w.set_busy(terminal, false, false);
    w.claude_session(tree, false, (w.app_now() / 1000) as u64);
    w.set_screen(terminal, &[reached, ""]);
    let until = w.app_now() + (60 + 54) * 60_000;
    assert_eq!(w.tick().await.seen[0]["limited"], json!(until));

    // A ms before its reset, its line still shown: still parked.
    w.clock.advance(until - 1 - w.app_now());
    assert!(w.tick().await.resumed.is_empty());
    w.clock.advance(1);
    let t = w.tick().await;
    assert_eq!(t.resumed, [json!({ "worker": wk["worker"], "resumed": true, "typed": false })], "{t:?}");
    assert_eq!(crate::fixture::worker(&w.app).await["status"], "working");
    let t = w.tick().await;
    assert!(t.seen.is_empty(), "its old line is no new limit: {t:?}");
    assert_eq!(crate::fixture::worker(&w.app).await["status"], "working");
}

/// The first turn can hit the limit before any tool call. Undoing a time
/// block leaves the engine's own wait and its account's reset intact.
#[tokio::test]
async fn a_first_turn_claude_limit_parks_even_after_a_time_block_is_undone() {
    use factorium_domain::issue::Blocker;

    let w = World::tokyo();
    w.host.programs.stablehand.lock().unwrap().portable("one", "claude-code", "sk-one");
    let wk = w.working(CLAUDE, "t").await;
    assert_eq!(wk["account"], "one");
    let terminal = wk["terminal"].as_str().unwrap();
    // The session holds only the brief, with no assistant response.
    w.set_busy(terminal, true, false);
    let reached = "∷ Usage limit reached again · set to continue automatically at 6:50pm";
    w.set_screen(
        terminal,
        &[
            reached,
            "  ⎿  You've hit your 5-hour limit · resets 6:50pm (Asia/Tokyo)",
            "────────────────────────────────────────",
            "❯",
            "────────────────────────────────────────",
            "  ⚠ Usage limit reached · limit resets 6:50pm",
            "    Continuing automatically at 6:50pm · esc to cancel · /usage-credits to",
            "    continue now",
        ],
    );
    let typed = sent(&w, &wk);
    // The world's clock reads 17:00. The separate wait is already gone.
    let block = Blocker::NotBefore(w.app_now() + 30 * 60_000);
    w.app.issue_block("web", 1, block.clone(), None, false).await.unwrap();
    w.app.issue_block("web", 1, block, None, true).await.unwrap();
    let until = w.app_now() + 110 * 60_000;
    let t = w.tick().await;
    assert_eq!(t.seen, [json!({ "worker": wk["worker"], "limited": until, "said": reached })], "{t:?}");
    assert_eq!(w.host.programs.stablehand.lock().unwrap().limits["one"], Some(until));
    let issue = w.app.issue_show_steps("web", 1).await.unwrap();
    assert_eq!(issue["spent"]["tokens"], json!({ "in": 0, "out": 0 }));
    assert_eq!(issue["status"], "parked");
    assert_eq!(issue["waits"], json!([]));
    let parks = &issue["spent"]["attempts"][0]["steps"]["parks"];
    assert_eq!(parks[1]["until"], json!(until), "{parks}");
    assert_eq!(w.app.doctor().await.unwrap()["limited"][0]["until"], json!(until));

    w.clock.advance(until - 1 - w.app_now());
    assert!(w.tick().await.resumed.is_empty());
    w.clock.advance(1);
    assert_eq!(w.tick().await.resumed, [json!({ "worker": wk["worker"], "resumed": true, "typed": false })]);
    assert!(w.tick().await.seen.is_empty(), "the old screen cannot park it again");
    assert_eq!(w.worker_on("web", 1).await["status"], "working");
    assert_eq!(sent(&w, &wk), typed);
}

/// A Claude Code worker on the host's own login (stablehand says no account) at its usage
/// limit rests that login, not stablehand's books: until its reset, no worker starts on it.
#[tokio::test]
async fn a_worker_on_the_host_s_own_login_at_its_limit_rests_that_login_until_the_reset() {
    let w = World::tokyo();
    w.advance(11 * 60 + 56);
    w.checkout("web").await;
    w.kit_of(&[CLAUDE]).await;
    w.host.programs.stablehand.lock().unwrap().fault = Some("its books are of a schema it cannot read".into());
    w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
    w.tick().await;
    let wk = crate::fixture::worker(&w.app).await;
    assert_eq!(wk["account"], json!(null), "{wk}");
    let (terminal, tree) = (wk["terminal"].as_str().unwrap(), wk["worktree"].as_str().unwrap());
    w.set_busy(terminal, false, false);
    w.claude_session(tree, false, (w.app_now() / 1000) as u64);
    w.set_screen(terminal, &["∷ Usage limit reached · set to continue automatically at 6:50am", ""]);
    let until = w.app_now() + (60 + 54) * 60_000;
    let t = w.tick().await;
    assert_eq!(t.seen[0]["limited"], json!(until), "{t:?}");
    assert!(w.host.programs.stablehand.lock().unwrap().limits.is_empty(), "stablehand is not told");

    w.checkout("api").await;
    w.app.issue_add("api", "u", "body", false, &[]).await.unwrap();
    let t = w.tick().await;
    assert!(t.started.is_none(), "{t:?}");
    let ready = w.doctor().await["ready"].clone();
    assert!(ready.to_string().contains(&format!("at its limit until {until}")), "{ready}");
}

/// What Claude Code draws at its limit, and the footer it leaves a moment
/// after the reset, both naming 6:50am.
const REACHED: &str = "∷ Usage limit reached · set to continue automatically at 6:50am";
const FOOTER: &str = "⚠ Usage limit reached · limit resets 6:50am";

/// A Claude Code worker on stablehand's account `one`, parked at 04:56 on
/// its limit until 06:50: the worker and that time.
async fn limited_on_one(w: &World) -> (Value, i64) {
    w.advance(11 * 60 + 56);
    w.host.programs.stablehand.lock().unwrap().portable("one", "claude-code", "sk-one");
    let wk = w.working(CLAUDE, "t").await;
    assert_eq!(wk["account"], "one");
    w.set_busy(wk["terminal"].as_str().unwrap(), false, false);
    w.set_screen(wk["terminal"].as_str().unwrap(), &[REACHED, ""]);
    let until = w.app_now() + (60 + 54) * 60_000;
    assert_eq!(w.tick().await.seen[0]["limited"], json!(until));
    assert_eq!(booked(w), Some(until));
    (wk, until)
}

/// Until when stablehand has account `one` at its limit.
fn booked(w: &World) -> Option<i64> {
    w.host.programs.stablehand.lock().unwrap().limits["one"]
}

/// Within an hour of a limit's reset, only the same reset time lingers
/// (dated or undated, or an undated reset reading as tomorrow's); another
/// reset time in that window is a new limit, and a dated one a day later is
/// too.
#[test]
fn a_lingering_limit_matches_only_its_own_reset_within_the_hour() {
    use factorium_domain::when::{DAY, HOUR};
    use factorium_domain::worker::Limit;

    let limit = Limit { said: "old".into(), until: 10 * DAY, at: 10 * DAY - HOUR, goes_on: true };
    let now = limit.until + 15_000;
    assert!(limit.lingers(limit.until, true, now), "same dated reset lingers");
    assert!(limit.lingers(limit.until, false, now), "same undated reset lingers");
    assert!(limit.lingers(limit.until + DAY, false, now), "undated reset reading as tomorrow lingers");
    assert!(!limit.lingers(limit.until + DAY, true, now), "dated reset a day later is a new limit");
    assert!(!limit.lingers(limit.until + HOUR, false, now), "another undated reset in the window is new");
    assert!(!limit.lingers(limit.until + HOUR, true, now), "another dated reset in the window is new");
}

/// The footer, its status row scrolled away, seen 15 s after its reset
/// names the reset just past, not tomorrow's: it parks nobody, stablehand
/// hears of none, and a word is typed. The same words a day on are a limit.
#[tokio::test]
async fn a_limit_s_footer_still_shown_just_after_its_reset_is_no_new_limit() {
    let w = World::tokyo();
    let (wk, until) = limited_on_one(&w).await;
    let terminal = wk["terminal"].as_str().unwrap();
    w.clock.advance(until - w.app_now());
    assert_eq!(
        w.app.issue_comment("web", 1, "at reset").await.unwrap()["delivery"],
        "submitted",
        "a message at the exact ms of the reset is no longer held"
    );
    assert_eq!(w.tick().await.resumed.len(), 1);
    w.clock.advance(15_000);
    w.set_screen(terminal, &[FOOTER, ""]);
    let t = w.tick().await;
    assert!(t.seen.is_empty(), "{t:?}");
    assert_eq!(crate::fixture::worker(&w.app).await["status"], "working");
    assert_eq!(booked(&w), Some(until), "stablehand is told no new limit");
    assert_eq!(w.app.watch_tell(id(&wk), "go on", false).await.unwrap()["delivery"], "submitted");

    w.set_busy(terminal, false, false);
    w.advance(2 * 60);
    let t = w.tick().await;
    assert_eq!(t.seen[0]["limited"], json!(until + 24 * 3_600_000), "long after the reset it is one: {t:?}");
}

/// A worker that ran a turn since its limit was seen is at none, whatever
/// its screen still shows: a word for it is typed, and the next tick has it
/// working and stablehand told that the limit is over.
#[tokio::test]
async fn a_message_to_a_worker_that_ran_a_turn_since_its_limit_is_typed() {
    let w = World::tokyo();
    let (wk, _) = limited_on_one(&w).await;
    assert_eq!(w.app.issue_comment("web", 1, "use v1").await.unwrap()["delivery"], "held");
    w.advance(5);
    w.set_busy(wk["terminal"].as_str().unwrap(), false, false);
    assert_eq!(w.app.issue_comment("web", 1, "use v2").await.unwrap()["delivery"], "submitted");
    let typed = sent(&w, &wk);
    assert!(typed[typed.len() - 2].ends_with("use v1") && typed[typed.len() - 1].ends_with("use v2"), "{typed:?}");
    let t = w.tick().await;
    assert_eq!(t.resumed, [json!({ "worker": wk["worker"], "resumed": true, "typed": false })], "{t:?}");
    assert_eq!(crate::fixture::worker(&w.app).await["status"], "working");
    assert!(booked(&w).unwrap() <= w.app_now() + 2_000, "the account is free again");
}

/// Its own `worker done` ends its limit: stablehand is told so, and its red
/// landing is typed at it, not held until the reset.
#[tokio::test]
async fn a_worker_s_done_ends_its_limit_for_its_messages_and_its_account() {
    let w = World::tokyo();
    let (wk, _) = limited_on_one(&w).await;
    w.commit(&worktree(&wk), "RED", "x");
    w.app.worker_done(id(&wk), None).await.unwrap();
    assert!(booked(&w).unwrap() <= w.app_now() + 2_000, "the account is free again");
    let t = w.tick().await;
    assert!(t.landed[0]["red"].is_string(), "{t:?}");
    let outbox = w.app.outbox_of(Some(id(&wk))).await.unwrap();
    let red = outbox["messages"].as_array().unwrap().last().unwrap().clone();
    assert!(red["text"].as_str().unwrap().contains("landing was red"), "{red}");
    assert_eq!(red["outcome"]["outcome"], "submitted", "{red}");
}

/// `watch restart` of a worker parked on a limit: its screen showing it,
/// nothing is typed and the answer says it is not resumed; showing none, the
/// limit is over, for its session and its account.
#[tokio::test]
async fn a_restart_ends_a_limit_the_screen_no_longer_shows_and_else_says_it_is_held() {
    let w = World::new();
    let wk = w.working("agy=agy", "t").await;
    spent(&w, &wk, 1);
    w.tick().await;
    let typed = sent(&w, &wk).len();
    let held = w.app.watch_restart(id(&wk), "go on", false).await.unwrap();
    assert_eq!((&held["resumed"], &held["delivery"]), (&json!(false), &json!("held")), "{held}");
    assert_eq!(sent(&w, &wk).len(), typed);

    w.set_screen(wk["terminal"].as_str().unwrap(), &["> ", "? for shortcuts"]);
    let said = w.app.watch_restart(id(&wk), "go on now", false).await.unwrap();
    assert_eq!((&said["resumed"], &said["delivery"]), (&json!(true), &json!("submitted")), "{said}");
    assert!(sent(&w, &wk).last().unwrap().contains("go on now"));
    assert_eq!(crate::fixture::worker(&w.app).await["status"], "working");
}
