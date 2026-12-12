//! A landing waiting its turn is checked for its merge onto the proving tip
//! as soon as `done` asks, and again on every move of the tip; one that no
//! longer merges is told at once and leaves the line, without waiting its
//! turn (factorium#307).

use crate::fixture::{World, bounded, until_file, worktree};

/// Three workers at work on `web`, on #1 to #3.
async fn three_at_work(w: &World) {
    w.checkout("web").await;
    w.kit().await;
    w.app.settings_set(Some("silent_bound"), Some(1_000_000)).await.unwrap();
    for title in ["a", "b", "c"] {
        w.app.issue_add("web", title, "body", false, &[]).await.unwrap();
    }
    for _ in 0..3 {
        w.tick().await;
    }
}

/// What the tick said of the worker on `web`#`n`'s landing, if it was red.
async fn red_of(w: &World, landed: &[serde_json::Value], n: u64) -> Option<String> {
    let wk = w.worker_on("web", n).await;
    landed.iter().find(|l| l["worker"] == wk["worker"]).and_then(|l| l["red"].as_str().map(str::to_string))
}

#[tokio::test]
async fn a_landing_that_no_longer_merges_once_another_lands_is_told_on_that_tick_ahead_of_its_turn() {
    let w = World::new();
    three_at_work(&w).await;
    // No room beside a gate that runs: #2's waits for #1's.
    w.host.reading.lock().unwrap().cpu_busy = 99;
    // #1 and #3 change the same line; #2 asks before #3.
    for (n, file, text) in [(1, "README", "one\n"), (2, "two.txt", "two\n"), (3, "README", "three\n")] {
        w.done(&w.worker_on("web", n).await, file, text).await;
        w.advance(1);
    }
    let t = w.tick_alone().await;
    assert!(t.landed.iter().all(|l| l.get("red").is_none()), "all merge onto the tip: {:?}", t.landed);
    w.app.held_ended().await;

    let t = w.until_landed().await;
    assert!(t.landed.iter().any(|l| l["landed"] == "web#1"), "{:?}", t.landed);
    let red = red_of(&w, &t.landed, 3).await.unwrap_or_else(|| panic!("#3 told now: {:?}", t.landed));
    assert!(red.contains("does not merge") && red.contains("conflicts in: README"), "{red}");
    assert_eq!(w.worker_on("web", 3).await["status"], "working", "it left the line");
    assert_eq!(w.worker_on("web", 2).await["status"], "landing", "#2 merges and keeps its place");
    let wk = w.worker_on("web", 3).await;
    let told = w.terminal(wk["terminal"].as_str().unwrap()).sent;
    assert!(told.last().unwrap().contains("does not merge"), "{told:?}");
    assert_eq!(w.tick().await.landed[0]["landed"], "web#2");
}

#[tokio::test]
async fn done_on_a_branch_that_conflicts_with_the_tip_is_red_on_its_tick_while_another_landing_gates() {
    let w = World::new();
    w.two_at_work().await;
    w.push_by_hand("web", "proving", "README", "theirs\n");
    w.done(&w.worker_on("web", 1).await, "one.txt", "x").await;
    let t = w.tick_stacked().await;
    assert!(t.landed.is_empty() && w.app.moves_run(), "#1's fast gate runs beside: {:?}", t.landed);

    w.done(&w.worker_on("web", 2).await, "README", "mine\n").await;
    let t = w.tick_stacked().await;
    let red = red_of(&w, &t.landed, 2).await.unwrap_or_else(|| panic!("#2 red now: {:?}", t.landed));
    assert!(red.contains("does not merge") && red.contains("conflicts in: README"), "no gate ran: {red}");
    assert_eq!(w.worker_on("web", 2).await["status"], "working");
    let mut landed = t.landed;
    landed.extend(w.tick().await.landed);
    assert!(landed.iter().any(|l| l["landed"] == "web#1"), "{landed:?}");
}

#[tokio::test]
async fn a_conflict_only_in_a_regenerated_record_is_not_red_and_keeps_its_place() {
    let w = World::new();
    w.two_at_work().await;
    let toml =
        "[gate]\nfast = \"test ! -e RED && git log -1 --format=%P > rec/gen.json\"\nregenerated = [\"rec/*.json\"]\n";
    w.land_by_hand("web", "factorium.toml", toml);
    std::fs::create_dir_all(w.dir.join("by-hand/rec")).unwrap();
    w.land_by_hand("web", "rec/gen.json", "start\n");
    w.done(&w.worker_on("web", 2).await, "two.txt", "x").await;
    w.advance(1);
    let wk = w.worker_on("web", 1).await;
    std::fs::create_dir_all(worktree(&wk).join("rec")).unwrap();
    w.done(&wk, "rec/gen.json", "mine\n").await;

    let t = w.tick_alone().await;
    assert!(red_of(&w, &t.landed, 1).await.is_none(), "{:?}", t.landed);
    assert_eq!(w.worker_on("web", 1).await["status"], "landing", "it keeps its place");
    let mut t = w.tick().await;
    t.landed.extend(w.tick().await.landed);
    let landed: Vec<_> = t.landed.iter().filter_map(|l| l["landed"].as_str()).collect();
    assert_eq!(landed, ["web#2", "web#1"], "{:?}", t.landed);
}

#[tokio::test]
async fn a_landing_stacked_on_one_that_regenerated_a_record_regenerates_it_on_its_own_merge() {
    let w = World::new();
    w.two_at_work().await;
    // Each gate holds until released, then writes the record from its merge's parents.
    let hold = w.dir.join("hold");
    let fast = format!("({}) && git log -1 --format=%P > rec/gen.json", w.holds(&hold));
    let toml = format!("[gate]\nfast = \"{fast}\"\nregenerated = [\"rec/*.json\"]\n");
    w.land_by_hand("web", "factorium.toml", &toml);
    std::fs::create_dir_all(w.dir.join("by-hand/rec")).unwrap();
    w.land_by_hand("web", "rec/gen.json", "start\n");
    // #1 conflicts in the record and stacks first; #2, clean, stacks on it.
    let wk = w.worker_on("web", 1).await;
    std::fs::create_dir_all(worktree(&wk).join("rec")).unwrap();
    w.done(&wk, "rec/gen.json", "mine\n").await;
    w.advance(1);
    w.done(&w.worker_on("web", 2).await, "two.txt", "x").await;

    // Both gates run at once: #2's starts beside #1's.
    assert!(w.tick_stacked().await.landed.is_empty());
    w.advance(1);
    assert!(w.tick_alone().await.landed.is_empty());
    std::fs::write(hold.join("release"), "").unwrap();
    w.app.held_ended().await;
    let t = w.until_landed().await;
    let landed: Vec<_> = t.landed.iter().filter_map(|l| l["landed"].as_str()).collect();
    assert_eq!(landed, ["web#1", "web#2"], "in one push: {:?}", t.landed);
    // Proving's tip is #2's merge amended with the record its gate regenerated, not the copy below.
    let remote = w.dir.join("remotes/web.git");
    let record = w.git(&remote, &["show", "proving:rec/gen.json"]).unwrap();
    let parents = w.git(&remote, &["log", "-1", "--format=%P", "proving"]).unwrap();
    assert_eq!(t.landed[0]["commit"], parents.split_whitespace().next().unwrap(), "the original lower merge");
    assert_eq!(t.landed[1]["commit"], w.remote_tip("web", "proving"), "the amended upper merge");
    assert_eq!(record.trim(), parents.trim(), "regenerated on #2's merge");
    let message = w.git(&remote, &["log", "-1", "--format=%B", "proving"]).unwrap();
    assert!(message.contains("from the copy below it: rec/gen.json"), "{message}");
}

#[tokio::test]
async fn a_merge_check_git_refuses_is_red_in_gits_words() {
    let w = World::new();
    w.two_at_work().await;
    let wk = w.worker_on("web", 1).await;
    let (tree, branch) = (worktree(&wk), wk["branch"].as_str().unwrap().to_string());
    // A branch of a history of its own: git refuses to merge it at all.
    w.git(&tree, &["checkout", "-q", "--orphan", "alone"]).unwrap();
    w.git(&tree, &["commit", "-qm", "alone"]).unwrap();
    w.git(&tree, &["branch", "-qf", &branch, "alone"]).unwrap();
    w.git(&tree, &["checkout", "-q", &branch]).unwrap();
    w.app.worker_done(crate::fixture::id(&wk), None).await.unwrap();
    let t = w.tick_stacked().await;
    let red = red_of(&w, &t.landed, 1).await.unwrap_or_else(|| panic!("red: {:?}", t.landed));
    assert!(red.contains("does not merge") && red.contains("unrelated histories"), "{red}");
}

#[tokio::test]
async fn a_landing_that_no_longer_merges_is_told_no_earlier_than_the_push_it_conflicts_with_lands() {
    let w = World::new();
    w.two_at_work().await;
    // #1 and #2 change the same line: #2 does not merge onto #1's layer, and waits its turn.
    w.done(&w.worker_on("web", 1).await, "README", "one\n").await;
    w.advance(1);
    w.done(&w.worker_on("web", 2).await, "README", "two\n").await;
    // origin moves proving at #1's push, then holds the push until the scenario lets it.
    let hold = w.dir.join("push");
    let hook = w.dir.join("remotes/web.git/hooks/post-receive");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, format!("#!/bin/sh\n{}\n", w.holds(&hold))).unwrap();
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let tip = w.remote_tip("web", "proving");
    // The tick that merges both beside the ticks, then the one that stacks #1 and asks its gate.
    let mut t = w.tick_fetched().await;
    let motion = || w.app.landing_motion(Some("web"));
    assert!(motion().active());
    assert!(!w.app.landing_motion(Some("api")).active());
    assert!(bounded("their merges ending", motion().until_stacked()).await);
    let made = w.host.programs.backend.made.lock().unwrap().values().map(|(name, _)| name.clone()).collect::<Vec<_>>();
    assert!(!made.iter().any(|n| n.contains("web#2")), "#2's work dir ends with its merge: {made:?}");
    t.then(w.tick_alone().await);
    assert!(t.landed.is_empty(), "#1's gate runs beside, #2 merges onto the tip: {:?}", t.landed);
    assert!(motion().active());
    bounded("#1's gate ending", motion().ended()).await;
    let t = w.tick_alone().await;
    assert!(t.landed.is_empty(), "#1's push starts: {:?}", t.landed);
    until_file(&hold.join("started")).await;
    assert_ne!(w.remote_tip("web", "proving"), tip, "proving moved, its push not answered yet");

    let t = w.tick_alone().await;
    assert!(t.landed.is_empty(), "nothing told before #1 lands: {:?}", t.landed);
    assert_eq!(w.worker_on("web", 2).await["status"], "landing");

    std::fs::write(hold.join("release"), "").unwrap();
    assert!(motion().active());
    bounded("#1's push ending", motion().ended()).await;
    let t = w.tick_fetched().await;
    let landed = t.landed.iter().position(|l| l["landed"] == "web#1").unwrap_or_else(|| panic!("{:?}", t.landed));
    let wk = w.worker_on("web", 2).await;
    let red = t.landed.iter().position(|l| l["worker"] == wk["worker"]).unwrap_or_else(|| panic!("{:?}", t.landed));
    assert!(!motion().active());
    assert!(landed < red, "#1 lands, then #2 is told: {:?}", t.landed);
    assert!(t.landed[red]["red"].as_str().unwrap().contains("conflicts in: README"), "{:?}", t.landed);
}
