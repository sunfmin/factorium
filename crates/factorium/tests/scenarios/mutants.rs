//! A checkout whose slimfit holds the record of its mutants at the base
//! (`[check] mutants_target`): its landings wait for their fast gate alone,
//! and before a promotion's slow gate one issue picks, runs and answers the
//! mutants of everything landed since the base.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::fixture::{BackendCall, CLAUDE, LOOK, World, bounded, id, link_bin, paused, worktree};
use crate::work_dirs::backend_held;

/// slimfit.toml holding the record at the base.
const HELD: &str = "[[suite]]\nname = \"rust\"\npreset = \"rust\"\n\n[check]\nmutants_target = \"origin/main\"\n";

/// What `slimfit check --mutants --target` answers of a range from `from`
/// adding `lines` source lines, holding `records`.
fn listing(from: &str, lines: u64, records: &[&str]) -> String {
    let landing = json!({ "target": "origin/main", "from": from, "lines": lines, "records": records });
    json!({ "landing": landing, "candidates": { "rust": [] }, "next": "" }).to_string()
}

/// What the world's brief of `worker` (`web-1-1`) says.
fn brief(w: &World, worker: &str) -> String {
    std::fs::read_to_string(w.data().brief(worker)).unwrap()
}

const NO_MUTANTS: &str = "pick and run no mutants before `done`";

/// `web` at work on #1, whose change holds the record at the base: what slimfit lists of the
/// range owes one. Answers the base it starts from.
async fn held(w: &World) -> String {
    let wk = w.working(CLAUDE, "a").await;
    let main = w.remote_tip("web", "main");
    w.host.programs.slimfit.lock().unwrap().answers.insert("check".into(), listing(&main, 3, &[]));
    w.done(&wk, "slimfit.toml", HELD).await;
    main
}

/// How many listings of a range's mutants slimfit was asked for.
fn listed(w: &World) -> usize {
    w.host.ran.lock().unwrap().iter().filter(|r| r.contains("--mutants")).count()
}

/// Ticks until one starts the `n`th listing, and until that ended, no tick having collected it. Not the
/// tick that tells a landing: it releases the worker's worktree beside it, git can refuse the
/// promotion's while the last one's record goes, and then a later tick lists.
async fn until_listed(w: &World, n: usize) {
    bounded("a listing", async {
        while listed(w) < n {
            w.tick_fetched().await;
            w.app.held_ended().await;
        }
    })
    .await;
}

/// The issue `web`#`n`, as `issue show` answers it.
async fn shown(w: &World, n: u64) -> Value {
    w.app.issue_show("web", n).await.unwrap()
}

#[tokio::test]
async fn proving_ahead_with_nothing_landed_waits_for_its_mutants_before_gating() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    let main = w.remote_tip("web", "main");
    w.push_by_hand("web", "proving", "slimfit.toml", HELD);
    let tip = w.remote_tip("web", "proving");
    w.host.programs.slimfit.lock().unwrap().answers.insert("check".into(), listing(&main, 3, &[]));
    let t = w.tick().await;
    let filed = t.lines.iter().find(|l| l["mutants"] == "web#1").unwrap_or_else(|| panic!("{:?}", t.lines));
    assert_eq!(filed["range"], format!("{main}..{tip}"));
    assert_eq!(shown(&w, 1).await["tasks"][0]["kind"], "promotion-mutants");
    assert!(w.host.ran.lock().unwrap().iter().any(|r| r.contains("--mutants --target origin/main")));
    assert_eq!(w.remote_tip("web", "main"), main);
    assert!(!w.data().gate_outputs("web").exists());
}

/// By hand the promotion waits for the listing, then goes on even when the range owes a record.
#[tokio::test]
async fn promote_by_hand_lists_the_range_and_goes_on_past_what_it_owes() {
    let w = World::new();
    w.two_at_work().await;
    let main = w.remote_tip("web", "main");
    w.host.programs.slimfit.lock().unwrap().answers.insert("check".into(), listing(&main, 3, &[]));
    w.done(&w.worker_on("web", 1).await, "slimfit.toml", HELD).await;
    let tip = w.tick().await.landed[0]["commit"].clone();
    let (hook, starts, end) = paused();
    w.host.programs.slimfit.lock().unwrap().during = Some(hook);
    let listing = async {
        bounded("the manual listing starting", starts).await.unwrap();
        let doctor = w.doctor().await;
        assert_eq!(doctor["moving"][0]["phase"], "listing");
        assert_eq!(w.remote_tip("web", "main"), main);
        end.send(()).unwrap();
    };
    let cli = w.run();
    let (answer, ()) = tokio::join!(cli.promote("web"), listing);
    assert_eq!(answer.unwrap()["tip"], tip);
    assert_eq!(w.remote_tip("web", "main"), tip);
    assert!(w.app.issue_show("web", 3).await.is_err());
    assert_eq!(w.host.ran.lock().unwrap().iter().filter(|r| r.contains("--mutants --target origin/main")).count(), 1);
}

#[tokio::test]
async fn a_promotion_files_its_mutants_issue_waits_for_its_landing_then_promotes_a_tip_that_holds_the_record() {
    let w = World::new();
    let main = held(&w).await;
    // slimfit's listing runs beside the ticks: asked once, by a tick before the one that files.
    let (mut t, mut before) = (factorium::Tick::default(), 0);
    for _ in 0..10 {
        if t.lines.iter().any(|l| l["mutants"].is_string()) {
            break;
        }
        bounded("its line move ending", w.app.held_ended()).await;
        before = listed(&w);
        let n = w.tick_fetched().await;
        (t.lines, _) = (n.lines, t.landed.extend(n.landed));
    }
    assert_eq!((before, listed(&w)), (1, 1), "{:?}", t.lines);
    // The landing waits for its fast gate alone, though what it adds owes a record.
    assert_eq!(t.landed[0]["landed"], "web#1", "{:?}", t.landed);
    let filed = t.lines.iter().find(|l| l["mutants"].is_string()).unwrap_or_else(|| panic!("{:?}", t.lines));
    assert_eq!(filed["mutants"], "web#2");
    let tip = w.remote_tip("web", "proving");
    assert_eq!(filed["range"], format!("{main}..{tip}"));
    assert_eq!(w.remote_tip("web", "main"), main, "no slow gate yet: the promotion waits for its mutants");
    let ran = w.host.ran.lock().unwrap().join("\n");
    assert!(ran.contains("--mutants --target origin/main"), "slimfit was asked of the range: {ran}");
    let issue = shown(&w, 2).await;
    assert!(issue["title"].as_str().unwrap().starts_with("Mutants of "), "{issue}");
    let body = issue["body"].as_str().unwrap();
    assert!(body.contains(&format!("factorium worker pick-mutants --target {main}")), "{body}");
    let sample = format!("factorium worker exclusive --background -- slimfit check --sample 5 --target {main}`");
    assert!(body.contains(&sample) && body.contains(".slimfit/samples/<tip>.json"), "{body}");
    // The branch may already sit at the range's tip: no command takes the range by it.
    assert!(!body.contains("--target origin/main"), "{body}");
    // The sample rides the picks' own run: drawn with the picks left out, and no second run
    // replaces the picks' measurement before record-mutants reads it.
    let picks = format!("slimfit check --target {main} --mutants <name>... --why <why>... --sample 5`");
    assert!(body.contains(&picks), "{body}");
    // A test that kills a survivor drops the picks' measurement: the run
    // goes again before the record.
    let again = format!(
        "run step 2's run again on the edited tree, the same command, with the same `--target {main}` and `--sample 5`"
    );
    assert!(body.contains(&again) && body.find(&again) < body.find("record-mutants` and the"), "{body}");
    let (record, ratchet) =
        (body.find("record-mutants` and the").unwrap(), body.find("`slimfit ratchet --target").unwrap());
    assert!(record < ratchet && !body.contains("once the picks have ended"), "{body}");
    assert_eq!(issue["tasks"][0]["kind"], "promotion-mutants");
    // Its worker took it at once; its brief does not tell it to skip them, nor did #1's, before the setting.
    let wk = w.worker_on("web", 2).await;
    assert!(!brief(&w, "web-2-1").contains(NO_MUTANTS) && !brief(&w, "web-1-1").contains(NO_MUTANTS));
    assert!(unlisted(&w.app).await.is_empty(), "a listing that succeeded is no finding");
    let doctor = w.app.doctor().await.unwrap();
    let waits = &doctor["mutants"][0];
    assert_eq!((waits["issue"].clone(), waits["left_s"].clone()), (json!("web#2"), json!(1800)), "{doctor}");

    // Idle while its worker waits for the watch, the promotion is due: it waits for its mutants,
    // files no second issue and runs no slow gate.
    w.app.worker_escalate(id(&wk), "which picks?").await.unwrap();
    w.advance(5);
    let t = w.tick().await;
    assert!(t.lines.is_empty(), "{:?}", t.lines);
    assert_eq!(w.remote_tip("web", "main"), main);

    // Its tests and record land on their fast gate; then the slow gate, and the base holds the record.
    w.host
        .programs
        .slimfit
        .lock()
        .unwrap()
        .answers
        .insert("check".into(), listing(&main, 3, &[".slimfit/mutants/a.json"]));
    w.app.watch_restart(id(&wk), "pick over the range", false).await.unwrap();
    w.done(&wk, "kills.rs", "x").await;
    let t = w.tick().await;
    assert_eq!(t.landed[0]["landed"], "web#2", "{:?}", t.landed);
    assert!(t.lines.iter().any(|l| l["promoted"] == "web"), "{:?}", t.lines);
    let landed = t.landed[0]["commit"].as_str().unwrap();
    assert_eq!(w.remote_tip("web", "main"), landed);
    assert_eq!(shown(&w, 2).await["status"], "closed");
    assert!(w.app.doctor().await.unwrap()["mutants"].as_array().unwrap().is_empty());

    // Now the checkout holds them at the base: a worker's brief says it runs none before `done`.
    w.app.issue_add("web", "b", "body", false, &[]).await.unwrap();
    w.tick().await;
    assert!(brief(&w, "web-3-1").contains(NO_MUTANTS), "{}", brief(&w, "web-3-1"));
}

/// A tick does not wait for a listing of the mutants still running beside it: the promotion
/// files its issue on a tick after the listing ended.
#[tokio::test]
async fn a_tick_goes_on_while_the_mutants_listing_runs() {
    let w = World::new();
    held(&w).await;
    // The listing runs until the scenario lets it end, or drops its end while unwinding.
    let (end, ends) = std::sync::mpsc::channel::<()>();
    w.host.programs.slimfit.lock().unwrap().during = Some(Box::new(move || {
        let _ = ends.recv();
    }));
    let quick = std::time::Duration::from_secs(20);
    let mut lines = Vec::new();
    for _ in 0..10 {
        // Until the listing starts, what runs beside is waited out; once it runs, the tick is not.
        let ran = listed(&w);
        if ran == 0 {
            bounded("its line move ending", w.app.held_ended()).await;
        }
        let t = tokio::time::timeout(quick, w.tick_fetched()).await.expect("a tick while the listing runs");
        lines.extend(t.lines);
        if ran == 1 {
            break;
        }
    }
    assert_eq!(listed(&w), 1, "{lines:?}");
    assert!(!lines.iter().any(|l| l["mutants"].is_string()), "filed before its listing ended: {lines:?}");
    end.send(()).unwrap();
    // Each tick until it has ended, a moment apart.
    for _ in 0..500 {
        if lines.iter().any(|l| l["mutants"].is_string()) {
            break;
        }
        bounded("its line move ending", w.app.held_ended()).await;
        tokio::time::sleep(crate::fixture::LOOK).await;
        lines.extend(w.tick_alone().await.lines);
    }
    assert!(lines.iter().any(|l| l["mutants"] == "web#2"), "{lines:?}");
    assert_eq!(listed(&w), 1, "the one listing it waited for");
}

/// The world's tick awaits a mutants listing beside the ticks through its one wait for what a
/// restart waits for: no tick runs while it lists, and the tick after it ended files the issue.
#[tokio::test]
async fn a_tick_awaits_the_mutants_listing_beside_it_and_ticks_none_while_it_runs() {
    let w = World::new();
    held(&w).await;
    // The listing runs until the scenario lets it end, or drops its end while unwinding.
    let (hook, starts, end) = paused();
    w.host.programs.slimfit.lock().unwrap().during = Some(hook);
    let watching = async {
        bounded("the listing starting", starts).await.unwrap();
        // The tick that started it ends first.
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let at = w.ticks.lock().unwrap().len();
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let during = w.ticks.lock().unwrap().len() - at;
        end.send(()).unwrap();
        during
    };
    let (t, during) = tokio::join!(w.tick(), watching);
    assert_eq!(during, 0, "no tick while the listing runs");
    assert!(t.lines.iter().any(|l| l["mutants"] == "web#2"), "{:?}", t.lines);
}

#[tokio::test]
async fn past_mutants_bound_or_with_no_worker_to_start_it_the_promotion_goes_on_and_the_issue_stays_open() {
    for how in ["past the bound", "no worker can start it"] {
        let w = World::new();
        let main = held(&w).await;
        if how == "no worker can start it" {
            // No account can start one: stablehand walks no order.
            w.host.programs.stablehand.lock().unwrap().order.clear();
        }
        let t = w.tick().await;
        assert!(t.lines.iter().any(|l| l["mutants"] == "web#2"), "{how}: {:?}", t.lines);
        assert_eq!(w.remote_tip("web", "main"), main, "{how}");
        if how == "past the bound" {
            assert!(t.started.is_some(), "its worker started: {t:?}");
            // The promotion is overdue before the mutants wait ends. The same
            // deadline removes the wait from doctor and makes the stall visible.
            w.app.settings_set(Some("promotion_bound"), Some(1200)).await.unwrap();
            w.advance(29);
            assert!(w.tick().await.lines.is_empty(), "within mutants_bound it waits");
            let before = w.doctor().await;
            assert_eq!(before["mutants"][0]["left_s"], 60);
            assert!(!crate::fixture::finding_keys(&before).iter().any(|k| k == "unpromoted:web"));
            w.advance(1);
            let due = w.doctor().await;
            assert_eq!(due["mutants"], json!([]));
            assert!(crate::fixture::finding_keys(&due).iter().any(|k| k == "unpromoted:web"));
        }
        let t = w.tick().await;
        assert!(t.lines.iter().any(|l| l["promoted"] == "web"), "{how}: {:?}", t.lines);
        assert_eq!(w.remote_tip("web", "main"), w.remote_tip("web", "proving"), "{how}");
        let open = if how == "past the bound" { "working" } else { "ready" };
        assert_eq!(shown(&w, 2).await["status"], open, "{how}: it stays open, its worker on it if one started");
        // A later promotion still owing for its range files none while it is open.
        w.stablehand_keeps(&["claude-code"]);
        w.app.issue_add("web", "b", "body", false, &[]).await.unwrap();
        // One start a tick; #2 starts ahead of #3, if it did not start yet.
        w.tick().await;
        w.tick().await;
        let wk = w.worker_on("web", 3).await;
        w.done(&wk, "b", "x").await;
        let mut lines = w.tick().await.lines;
        // #2's worker keeps the checkout busy: the promotion falls due by its bound.
        w.advance(31);
        lines.extend(w.tick().await.lines);
        assert!(lines.iter().any(|l| l["promoted"] == "web"), "{how}: {lines:?}");
        assert!(w.app.issue_show("web", 4).await.is_err(), "{how}: no second mutants issue");
    }
}

#[tokio::test]
async fn a_checkout_whose_slimfit_holds_no_record_at_the_base_promotes_as_before_and_asks_slimfit_nothing() {
    let w = World::new();
    let wk = w.working(CLAUDE, "a").await;
    w.done(&wk, "slimfit.toml", "[[suite]]\nname = \"rust\"\npreset = \"rust\"\n").await;
    let t = w.tick().await;
    assert!(t.lines.iter().any(|l| l["promoted"] == "web"), "{:?}", t.lines);
    let ran = w.host.ran.lock().unwrap().join("\n");
    assert!(!ran.contains("--mutants"), "{ran}");
    w.app.issue_add("web", "b", "body", false, &[]).await.unwrap();
    w.tick().await;
    assert!(!brief(&w, "web-2-1").contains(NO_MUTANTS), "its workers still run theirs before `done`");
}

#[tokio::test]
async fn the_mutants_issue_starts_ahead_of_an_ordinary_one_filed_before_it() {
    let w = World::new();
    held(&w).await;
    w.app.issue_add("web", "ordinary", "body", false, &[]).await.unwrap();
    // Memory short, admission starts neither while #1 lands and its promotion files #3.
    w.host.reading.lock().unwrap().memory_free = 5;
    let t = w.tick().await;
    assert!(t.lines.iter().any(|l| l["mutants"] == "web#3") && t.started.is_none(), "{t:?}");
    w.host.reading.lock().unwrap().memory_free = 60;
    let t = w.tick().await;
    assert_eq!(t.started.expect("one start")["issue"], "web#3", "ahead of web#2");
}

/// `web` at its cap of 2 with #2 and #3 live, #4 ready and ordinary, while
/// #1 lands with memory short and its promotion, due by its bound, files
/// the mutants issue #5.
async fn at_its_cap(w: &World) {
    w.app.settings_set(Some("silent_bound"), Some(1_000_000)).await.unwrap();
    w.app.settings_set(Some("workers_per_checkout"), Some(3)).await.unwrap();
    let wk = w.working(CLAUDE, "a").await;
    for title in ["b", "c"] {
        w.app.issue_add("web", title, "body", false, &[]).await.unwrap();
        w.tick().await;
    }
    w.app.settings_set(Some("workers_per_checkout"), Some(2)).await.unwrap();
    w.app.issue_add("web", "ordinary", "body", false, &[]).await.unwrap();
    w.host
        .programs
        .slimfit
        .lock()
        .unwrap()
        .answers
        .insert("check".into(), listing(&w.remote_tip("web", "main"), 3, &[]));
    w.done(&wk, "slimfit.toml", HELD).await;
    w.host.reading.lock().unwrap().memory_free = 5;
    assert_eq!(w.tick().await.landed[0]["landed"], "web#1");
    // Its workers keep the checkout busy: the promotion falls due by its bound.
    w.advance(60);
    let t = w.tick().await;
    assert!(t.lines.iter().any(|l| l["mutants"] == "web#5") && t.started.is_none(), "{t:?}");
}

/// On a checkout at its cap the mutants issue waits for memory as an ordinary one does,
/// then starts past the cap while the ordinary one still waits.
#[tokio::test]
async fn at_its_cap_the_mutants_issue_waits_for_memory_then_starts_and_an_ordinary_one_still_waits() {
    let w = World::new();
    at_its_cap(&w).await;
    let capped = w.doctor().await["capped"].clone();
    assert_eq!(capped, json!([{ "checkout": "web", "live": 2, "cap": 2, "waiting": ["web#4"] }]), "not web#5");
    let t = w.tick().await;
    assert!(t.started.is_none() && t.held.as_deref().unwrap_or("").starts_with("memory"), "memory short: {t:?}");
    w.host.reading.lock().unwrap().memory_free = 60;
    let t = w.tick().await;
    assert_eq!(t.started.expect("a start")["issue"], "web#5", "the cap does not hold it: {:?}", t.held);
    // Its worker counts as live: #4 waits for one more to end.
    assert_eq!(w.tick().await.started, None);
    assert_eq!(w.doctor().await["capped"][0]["live"], 3);
}

/// slimfit's refusal of the listing, as slimfit prints one (exit 2).
const REFUSED: &str =
    r#"{"error": [{"fault": "moonbit-mutants: turtles 0.5.1 is needed, found none", "fix": "moon install turtles"}]}"#;

/// Doctor's findings of `web`'s mutants unlisted.
async fn unlisted(app: &factorium::App) -> Vec<Value> {
    let doctor = app.doctor().await.unwrap();
    let found = doctor["findings"].as_array().unwrap().iter();
    found.filter(|f| f["key"].as_str().unwrap().starts_with("listing:")).cloned().collect()
}

/// A listing slimfit refuses holds no promotion back, once: doctor names the range promoted
/// without its mutants, after a restart too, one finding however many promotions it missed, until
/// a listing succeeds.
#[tokio::test]
async fn a_listing_slimfit_refuses_promotes_once_and_doctor_names_it_until_a_listing_succeeds() {
    let w = World::new();
    let main = held(&w).await;
    w.host.programs.slimfit.lock().unwrap().answers.insert("check".into(), REFUSED.into());
    let t = w.tick().await;
    assert!(t.lines.iter().any(|l| l["promoted"] == "web"), "{:?}", t.lines);
    let tip = w.remote_tip("web", "proving");
    assert_eq!(w.remote_tip("web", "main"), tip);
    for _ in 0..3 {
        w.advance(5);
        w.tick().await;
    }
    assert_eq!(listed(&w), 1, "listed once, not again and again");
    let found = unlisted(&w.app).await;
    assert_eq!(found.len(), 1, "{found:?}");
    let what = found[0]["what"].as_str().unwrap();
    let range = format!("{}..{}", &main[..10], &tip[..10]);
    assert!(what.contains("web") && what.contains(&range) && what.contains("turtles 0.5.1"), "{what}");
    assert!(found[0]["fix"].as_str().unwrap().contains("moon install turtles"), "{found:?}");
    // Kept in the database: a restarted daemon still names it.
    assert_eq!(unlisted(&w.run()).await, found);

    // A second promotion its listing misses: still one finding, its range from the first's base.
    w.stablehand_keeps(&["claude-code"]);
    w.app.issue_add("web", "b", "body", false, &[]).await.unwrap();
    w.tick().await;
    let wk = w.worker_on("web", 2).await;
    w.done(&wk, "b", "x").await;
    let mut lines = w.tick().await.lines;
    lines.extend(w.tick().await.lines);
    assert!(lines.iter().any(|l| l["promoted"] == "web"), "{lines:?}");
    let tip = w.remote_tip("web", "main");
    let found = unlisted(&w.app).await;
    assert_eq!(found.len(), 1, "{found:?}");
    let range = format!("{}..{}", &main[..10], &tip[..10]);
    assert!(found[0]["what"].as_str().unwrap().contains(&range), "{found:?}");

    // A later listing that succeeds, owing nothing: the finding goes.
    w.host.programs.slimfit.lock().unwrap().answers.insert("check".into(), listing(&tip, 0, &[]));
    w.app.issue_add("web", "c", "body", false, &[]).await.unwrap();
    w.tick().await;
    let wk = w.worker_on("web", 3).await;
    w.done(&wk, "c", "x").await;
    let mut lines = w.tick().await.lines;
    lines.extend(w.tick().await.lines);
    assert!(lines.iter().any(|l| l["promoted"] == "web"), "{lines:?}");
    assert!(unlisted(&w.app).await.is_empty());
}

/// `web`'s range `main..tip` (answered) promoted without its mutants.
async fn missed(w: &World) -> (String, String) {
    let main = held(w).await;
    w.host.programs.slimfit.lock().unwrap().answers.insert("check".into(), REFUSED.into());
    let t = w.tick().await;
    assert!(t.lines.iter().any(|l| l["promoted"] == "web"), "{:?}", t.lines);
    (main, w.remote_tip("web", "main"))
}

/// The command the finding's fix names files the range's issue, a promotion's own but that nothing
/// waits for it: the finding is gone, the watch gets no round of it, and a second run files none.
#[tokio::test]
async fn the_command_a_missed_ranges_finding_names_files_its_issue_and_ends_the_finding() {
    let w = World::new();
    let (main, tip) = missed(&w).await;
    w.advance(5);
    w.tick().await;
    assert!(w.app.watch_next().await.unwrap()["episodes"]["listing:web"].is_object(), "the watch hears of it");
    let found = unlisted(&w.app).await;
    let fix = found[0]["fix"].as_str().unwrap();
    // As the command line runs it: issue.rs, `issue_add_mutants_of_a_checkout_that_missed_none_files_none`.
    assert!(fix.contains("`factorium issue add-mutants web`"), "{fix}");
    // With `tip` unread in the checkout (no slimfit.toml holding `[check] mutants_target`),
    // `issue add-mutants` refuses `not_held`, files no issue, and leaves the finding.
    let other = w.checkout("other").await;
    w.app.checkout_remove("other").await.unwrap();
    w.app.checkout_remove("web").await.unwrap();
    w.app.checkout_add("web", &other, "main", "proving", None).await.unwrap();
    crate::fixture::refused(w.app.issue_add_mutants("web").await, "not_held");
    assert!(w.app.issue_show("web", 2).await.is_err(), "no issue filed on not_held");
    assert_eq!(unlisted(&w.app).await.len(), 1, "the finding stays");
    w.app.checkout_remove("web").await.unwrap();
    w.app.checkout_add("web", &w.dir.join("repos/web"), "main", "proving", None).await.unwrap();

    let issue = w.app.issue_add_mutants("web").await.unwrap();
    assert_eq!((&issue["number"], &issue["tasks"][0]["kind"]), (&json!(2), &json!("promotion-mutants")), "{issue}");
    assert_eq!(issue["title"], format!("Mutants of {}..{}", &main[..10], &tip[..10]));
    let body = issue["body"].as_str().unwrap();
    assert!(body.contains(&format!("{main}..{tip}")) && body.contains("Nothing waits for it."), "{body}");
    assert!(!body.contains("mutants_bound"), "no promotion waits for it: {body}");

    w.advance(5);
    w.tick().await;
    assert!(unlisted(&w.app).await.is_empty());
    assert!(w.app.watch_next().await.unwrap()["episodes"]["listing:web"].is_null(), "no round is due of it");
    crate::fixture::refused(w.app.issue_add_mutants("web").await, "no_range");
    assert!(w.app.issue_show("web", 3).await.is_err(), "one issue for the range");

    // The same steps as a promotion's own.
    let own = World::new();
    let from = held(&own).await;
    own.tick().await;
    let promotions = shown(&own, 2).await["body"].as_str().unwrap().replace(&from, &main);
    let steps = |body: &str| body.split_once("\n\n").unwrap().1.to_string();
    assert_eq!(steps(body), steps(&promotions));
}

/// Once the checkout's slimfit.toml no longer holds the record at the base, its promotion clears
/// the finding of a listing that failed.
#[tokio::test]
async fn a_failed_listing_is_no_finding_once_slimfit_holds_no_record_at_the_base() {
    let w = World::new();
    held(&w).await;
    w.host.programs.slimfit.lock().unwrap().answers.insert("check".into(), REFUSED.into());
    w.tick().await;
    assert_eq!(unlisted(&w.app).await.len(), 1);
    w.stablehand_keeps(&["claude-code"]);
    w.app.issue_add("web", "b", "body", false, &[]).await.unwrap();
    w.tick().await;
    let wk = w.worker_on("web", 2).await;
    w.done(&wk, "slimfit.toml", "[[suite]]\nname = \"rust\"\npreset = \"rust\"\n").await;
    let mut lines = w.tick().await.lines;
    lines.extend(w.tick().await.lines);
    assert!(lines.iter().any(|l| l["promoted"] == "web"), "{lines:?}");
    assert!(unlisted(&w.app).await.is_empty());
}

/// A listing that fails every time, its promotion's slow gate waiting its turn in a busy queue:
/// the tip is listed once, not once a tick, and promoted once the queue has room.
#[tokio::test]
async fn a_listing_that_fails_every_time_is_listed_once_while_the_slow_gate_waits_its_turn() {
    let w = World::new();
    // #2 keeps working all along: the promotion falls due by its bound.
    w.two_at_work().await;
    w.host.programs.slimfit.lock().unwrap().answers.insert("check".into(), REFUSED.into());
    w.done(&w.worker_on("web", 1).await, "slimfit.toml", HELD).await;
    assert_eq!(w.tick().await.landed[0]["landed"], "web#1");
    let lines = w
        .while_busy(async {
            w.advance(31);
            let mut lines = Vec::new();
            for _ in 0..4 {
                lines.extend(w.tick().await.lines);
                w.advance(1);
            }
            lines
        })
        .await;
    assert!(!lines.iter().any(|l| l["promoted"] == "web"), "its slow gate waited its turn: {lines:?}");
    assert_eq!(listed(&w), 1, "{lines:?}");
    let mut lines = w.tick().await.lines;
    lines.extend(w.tick().await.lines);
    assert!(lines.iter().any(|l| l["promoted"] == "web"), "{lines:?}");
    assert_eq!(listed(&w), 1);
    assert_eq!(unlisted(&w.app).await.len(), 1);
}

/// `web`'s next listings find slimfit missing: with `installing`, as another brew installs it, its
/// keg unlinked and its formula's lock held until the answer, that lock, is let go.
fn slimfit_missing(w: &World, installing: bool) -> Option<std::fs::File> {
    w.host.programs.slimfit.lock().unwrap().missing = true;
    let (keg, opt) = (w.dir.join("brew/Cellar/slimfit/0.1.0"), w.dir.join("brew/opt/slimfit"));
    std::fs::create_dir_all(keg.join("bin")).unwrap();
    std::fs::write(keg.join("bin/slimfit"), "").unwrap();
    std::fs::create_dir_all(opt.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&keg, &opt).unwrap();
    let locks = w.dir.join("brew/var/homebrew/locks");
    std::fs::create_dir_all(&locks).unwrap();
    installing.then(|| {
        let lock = std::fs::File::create(locks.join("slimfit.formula.lock")).unwrap();
        lock.lock().unwrap();
        lock
    })
}

/// Homebrew unlinks slimfit's keg before it links the new one: a listing that finds it missing
/// then is that install's, whether it still runs or has ended as the listing is judged. It lists
/// again, and the range's issue is filed.
#[tokio::test]
async fn a_listing_that_finds_slimfit_missing_as_brew_installs_it_lists_again_and_files() {
    let w = World::new();
    let main = held(&w).await;
    let lock = slimfit_missing(&w, true).unwrap();
    // Once more as the install runs, then judged once it ended.
    until_listed(&w, 2).await;
    w.host.programs.slimfit.lock().unwrap().missing = false;
    link_bin(&w.dir, "slimfit", w.app_now());
    lock.unlock().unwrap();
    bounded("the range's issue", async { while !w.tick().await.lines.iter().any(|l| l["mutants"] == "web#2") {} })
        .await;
    assert_eq!((listed(&w), w.recorded("Unlisted")), (3, 0));
    assert_eq!(w.remote_tip("web", "main"), main, "the promotion waits for its mutants");
}

/// slimfit missing with no install under way is a listing that failed, listed once; so is one an
/// install that never ends keeps missing, once its tries are spent. The promotion goes on.
#[tokio::test]
async fn a_listing_that_finds_slimfit_missing_for_good_is_unlisted_and_the_promotion_goes_on() {
    for (installing, tries) in [(false, 1), (true, 11)] {
        let w = World::new();
        held(&w).await;
        let _lock = slimfit_missing(&w, installing);
        bounded("the promotion going on", async {
            while !w.tick().await.lines.iter().any(|l| l["promoted"] == "web") {}
        })
        .await;
        assert_eq!((listed(&w), w.recorded("Unlisted")), (tries, 1), "installing: {installing}");
        let found = unlisted(&w.app).await;
        assert!(found[0]["what"].as_str().unwrap().contains("slimfit: No such file or directory"), "{found:?}");
    }
}

/// A record slimfit writes of the working tree at `commit`, with changes.
fn record_of(commit: &str) -> String {
    json!({ "tree": format!("{commit}+d1fba762150c532c"), "picker": "codex:a", "author": "claude-code:b" }).to_string()
}

/// The mutants issue of the range before often lands in this one, past `mutants_bound`: its
/// record, made of a tree at or before this range's base, or of its worker's own commit on one,
/// does not count. One made of this range does.
#[tokio::test]
async fn a_range_owes_its_record_when_the_only_one_it_holds_was_made_of_the_range_before() {
    const RECORD: &str = ".slimfit/mutants/a.json";
    for (made_of, owes) in [("the base", true), ("a commit of its worker's on the base", true), ("the range", false)] {
        let w = World::new();
        w.checkout("web").await;
        w.kit().await;
        w.land_by_hand("web", "slimfit.toml", HELD);
        let main = w.remote_tip("web", "main");
        let clone = w.dir.join("by-hand");
        // The record's own landing: a worker's branch, merged, as every landing is.
        let land = |start: &str, own: bool| {
            w.git(&clone, &["checkout", "-q", "-B", "worker", start]).unwrap();
            if own {
                w.commit(&clone, "kills.rs", "x");
            }
            let at = w.git(&clone, &["rev-parse", "HEAD"]).unwrap();
            w.commit(&clone, RECORD, &record_of(&at));
            w.git(&clone, &["checkout", "-q", "proving"]).unwrap();
            w.git(&clone, &["merge", "-q", "--no-ff", "-m", "Land", "worker"]).unwrap();
            w.git(&clone, &["push", "-q", "origin", "proving"]).unwrap();
        };
        w.push_by_hand("web", "proving", "new.rs", "fn f() {}");
        let start = if owes { main.clone() } else { w.remote_tip("web", "proving") };
        land(&start, made_of != "the base");
        w.host.programs.slimfit.lock().unwrap().answers.insert("check".into(), listing(&main, 3, &[RECORD]));
        let t = w.tick().await;
        let filed = t.lines.iter().any(|l| l["mutants"] == "web#1");
        let promoted = t.lines.iter().any(|l| l["promoted"] == "web");
        assert_eq!((filed, promoted), (owes, !owes), "made of {made_of}: {:?}", t.lines);
    }
}

/// What a listing that failed is kept as: slimfit's faults and fixes where it refused, else the
/// end of what it printed, and so when it could not start or printed nothing.
#[test]
fn a_failed_listing_keeps_slimfits_fault_and_fix_else_the_end_of_its_output() {
    use factorium_domain::mutants::listed;
    let two = r#"{"error": [{"fault": "a", "fix": "fa"}, {"fault": "b"}]}"#;
    assert_eq!(listed(false, two, ""), Err(("a; b".into(), Some("fa".into()))));
    let (said, fix) = listed(true, "1\n2\n3\n4\n5\n6\nnot json", "").unwrap_err();
    assert_eq!((said.as_str(), fix), ("it answered no listing: 3\n4\n5\n6\nnot json", None));
    let not_found = "slimfit: No such file or directory (os error 2)";
    assert_eq!(listed(false, "", not_found).unwrap_err().0, format!("it failed: {not_found}"));
    assert_eq!(listed(false, "", "").unwrap_err().0, "it failed, printing nothing");
    let listing = r#"{"landing": {}}"#;
    assert_eq!(listed(true, listing, "").unwrap()["landing"], json!({}));
    assert_eq!(listed(false, listing, ""), Err((format!("it failed: {listing}"), None)), "it failed: no listing");
}

#[tokio::test]
async fn a_listing_of_an_old_tip_cannot_file_for_the_new_one() {
    let w = World::new();
    let main = held(&w).await;
    until_listed(&w, 1).await;
    w.push_by_hand("web", "proving", "new", "new tip");
    let tip = w.remote_tip("web", "proving");
    w.host.programs.slimfit.lock().unwrap().answers.insert("check".into(), listing(&main, 0, &[]));
    // Collecting the old listing sets its work dir aside. The new listing
    // can reuse the path only once the backend has finished removing it.
    let mut t = w.tick_fetched().await;
    bounded("releasing the old listing's work dir", w.app.beside_ended()).await;
    t.then(w.tick().await);
    assert!(t.lines.iter().any(|l| l["promoted"] == "web" && l["tip"] == tip), "{:?}", t.lines);
    assert!(w.app.issue_show("web", 2).await.is_err());
    assert_eq!(listed(&w), 2);
}

/// `web`'s mutants issue #2 at work, its range `main..tip` (answered): another host's clone then
/// pushes onto proving, and the base to it, a commit of `file` holding `text` of `main`, answered too;
/// slimfit then lists nothing from the base.
async fn pushed_elsewhere(w: &World, file: &str, text: impl Fn(&str) -> String) -> (String, String, String) {
    let main = held(w).await;
    let t = w.tick().await;
    assert!(t.lines.iter().any(|l| l["mutants"] == "web#2"), "{:?}", t.lines);
    let tip = w.remote_tip("web", "proving");
    w.worker_on("web", 2).await;
    let clone = w.push_by_hand("web", "proving", file, &text(&main));
    w.git(&clone, &["push", "-q", "origin", "proving:main"]).unwrap();
    let base = w.remote_tip("web", "main");
    w.host.programs.slimfit.lock().unwrap().answers.insert("check".into(), listing(&base, 0, &[]));
    (main, tip, base)
}

/// Another host recorded the range and promoted it: once origin is fetched, nothing is owed here,
/// and the issue closes, naming the commit that added the record; its worker and its run end. The
/// tick, slow to close it, names the fetch it collected in its `moves`.
#[tokio::test]
async fn a_mutants_issue_closes_once_origins_base_holds_its_ranges_record_from_another_host() {
    let w = World::new();
    let record = |_: &str| r#"{"tree": "x", "picker": "codex:a", "author": "claude-code:b"}"#.into();
    let (main, tip, recorded) = pushed_elsewhere(&w, ".slimfit/mutants/elsewhere.json", record).await;
    let clock = w.clock.clone();
    w.host.programs.backend.on(BackendCall::Close, move |_: &str| clock.advance(2_000));
    let t = w.tick().await;
    let closed = t.lines.iter().find(|l| l["closed"] == "web#2").unwrap_or_else(|| panic!("{:?}", t.lines));
    assert_eq!(closed["range"], format!("{main}..{tip}"));
    assert_eq!(closed["record"], ".slimfit/mutants/elsewhere.json");
    let issue = shown(&w, 2).await;
    assert_eq!(issue["status"], "closed", "{issue}");
    let reason = issue["reason"].as_str().unwrap_or_else(|| panic!("{issue}"));
    assert!(reason.contains(&recorded), "the reason names the commit: {reason}");
    assert!(w.workers().await.is_empty(), "its worker ended: {:?}", w.workers().await);
    assert!(t.moves.iter().any(|m| m.step == "collecting the fetch of web" && m.ms >= 2_000), "{:?}", t.moves);
}

/// `web`'s mutants issue #2, recorded elsewhere, its worker's worktree holding a commit and a change
/// of its own; the tick that closes it ends while the backend's removal of that worktree is held.
/// Answers the worktree, and what lets the removal go on.
async fn closed_while_its_removal_is_held(w: &World) -> (PathBuf, std::sync::mpsc::Sender<()>) {
    pushed_elsewhere(w, ".slimfit/mutants/elsewhere.json", |_| r#"{"tree": "x"}"#.into()).await;
    let tree = worktree(&w.worker_on("web", 2).await);
    w.commit(&tree, "mine.txt", "mine");
    std::fs::write(tree.join("wip.txt"), "half done").unwrap();
    // A comparison worktree of slimfit's in it goes with it.
    let inner = tree.join(".slimfit/out/before");
    let exclude = w.dir.join("repos/web/.git/info/exclude");
    std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
    std::fs::write(&exclude, ".slimfit/out\n").unwrap();
    w.git(&tree, &["worktree", "add", "--quiet", "--detach", &inner.to_string_lossy(), "origin/proving"]).unwrap();
    let (starts, release) = backend_held(w, BackendCall::Remove, "web-2-1");
    let t = w.tick().await;
    assert!(t.lines.iter().any(|l| l["closed"] == "web#2"), "{:?}", t.lines);
    bounded("its removal through the backend", async {
        while starts.try_recv().is_err() {
            tokio::time::sleep(LOOK).await;
        }
    })
    .await;
    assert!(!tree.exists(), "set aside in the tick");
    assert!(t.discarded.is_empty(), "no orphan while it is removed: {:?}", t.discarded);
    let repo = w.dir.join("repos/web");
    for (file, text) in [("mine.txt", "mine"), ("wip.txt", "half done")] {
        assert_eq!(w.git(&repo, &["show", &format!("factorium/web-2-1-abandoned:{file}")]).unwrap(), text);
    }
    (tree, release)
}

/// Nothing is left of the worktree the closed #2's worker had: not its files, git's record of it, nor its branch.
fn gone(w: &World, tree: &Path) {
    assert!(!tree.exists());
    let left: Vec<_> = std::fs::read_dir(w.data().trash()).into_iter().flatten().flatten().map(|e| e.path()).collect();
    assert_eq!(left, Vec::<PathBuf>::new(), "its files are deleted");
    let repo = w.dir.join("repos/web");
    let listed = w.git(&repo, &["worktree", "list", "--porcelain"]).unwrap();
    assert!(!listed.contains("web-2-1"), "git forgot it: {listed}");
    assert_eq!(w.git(&repo, &["branch", "--list", "factorium/web-2-1"]).unwrap(), "", "its branch is the kept one");
}

/// Seen 2026-12-23: the delete of a mutants worker's worktree held the tick that closed its issue 106 s.
#[tokio::test]
async fn a_closed_mutants_issue_s_worktree_slow_to_remove_is_removed_beside_the_ticks_which_go_on() {
    let w = World::new();
    let (tree, release) = closed_while_its_removal_is_held(&w).await;
    for _ in 0..2 {
        w.advance(1);
        let t = w.tick_alone().await;
        assert!(t.discarded.is_empty(), "{:?}", t.discarded);
    }
    assert_eq!(w.finding_keys().await.iter().find(|k| k.starts_with("worktree:")), None);
    release.send(()).unwrap();
    bounded("its removal ending", w.app.beside_ended()).await;
    gone(&w, &tree);
    let t = w.tick_alone().await;
    assert!(!t.work_dirs.iter().any(|d| d["error"].is_string()), "nothing failed: {:?}", t.work_dirs);
}

/// The daemon dies once the worktree is set aside, before its removal: the next one finishes it.
#[tokio::test]
async fn a_worktree_set_aside_by_a_daemon_that_died_is_removed_by_the_next() {
    let mut w = World::new();
    let (tree, _dead) = closed_while_its_removal_is_held(&w).await;
    w.app = w.run();
    w.tick_alone().await;
    bounded("the orphan scan and its files' delete", w.app.beside_ended()).await;
    w.tick_alone().await;
    bounded("the discard of the set-aside worktree", w.app.beside_ended()).await;
    assert_eq!(w.tick_alone().await.discarded[0]["abandoned"], "factorium/web-2-1-abandoned");
    gone(&w, &tree);
    let kept = w.git(&w.dir.join("repos/web"), &["show", "factorium/web-2-1-abandoned:wip.txt"]).unwrap();
    assert_eq!(kept, "half done", "its work is kept still");
}

/// The base moved past the range with no record, or only the range before's: the issue is owed
/// still, as its body says.
#[tokio::test]
async fn a_mutants_issue_stays_open_when_origins_base_moved_past_its_range_with_no_record_of_it() {
    for file in ["elsewhere.rs", ".slimfit/mutants/before.json"] {
        let w = World::new();
        pushed_elsewhere(&w, file, record_of).await;
        let t = w.tick().await;
        assert!(!t.lines.iter().any(|l| l["closed"].is_string()), "{file}: {:?}", t.lines);
        assert_eq!(shown(&w, 2).await["status"], "working");
        w.worker_on("web", 2).await;
    }
}
