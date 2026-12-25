//! The global sync: after a cut that installs a formula (its tap moved) and after the promotion
//! of a rolesmith library (its roles or `global.md` moved), factorium runs `rolesmith source
//! update && rolesmith sync --global`, so a new tool or role reaches this host's agents. Its
//! failure fails neither move: it is doctor's finding until one works, retried beside the ticks
//! every 5 minutes so transient failures or watch-mended hosts clear on their own.

use serde_json::json;

use crate::fixture::{OPENS, World, bounded, paused};

/// The rolesmith commands run, oldest first, from the `n`th program run on.
fn rolesmith_ran(w: &World, n: usize) -> Vec<String> {
    let ran = w.host.ran.lock().unwrap();
    ran[n..].iter().filter_map(|r| r.strip_prefix("rolesmith ")).map(String::from).collect()
}

fn ran_so_far(w: &World) -> usize {
    w.host.ran.lock().unwrap().len()
}

const SYNC: [&str; 2] = ["source update --json", "sync --global --json"];

/// `name`'s base, made a rolesmith library whose cut installs nothing, and one issue of it ready.
async fn library(w: &World, name: &str) {
    w.checkout(name).await;
    w.kit().await;
    w.land_by_hand(name, "library.toml", "name = \"felix\"\n");
    w.land_by_hand(name, "factorium.toml", "[gate]\nfast = \"true\"\n\n[cut]\nsteps = [\"true\"]\n");
    w.app.issue_add(name, "a", "body", false, &[]).await.unwrap();
    w.tick().await;
}

#[tokio::test]
async fn a_failed_sync_leaves_the_cut_installed_and_the_promotion_done_and_is_a_finding_until_one_works() {
    let w = World::new();
    w.host.programs.rolesmith.lock().unwrap().global_refused = Some("a link at ~/.claude/CLAUDE.md".into());
    w.checkout("web").await;
    w.kit().await;
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    w.tick().await;
    let t = w.lands("web", 1, "a").await.tick;
    let cut = t.lines.iter().find(|l| l["cut"] == "web").expect("a cut ran");
    assert_eq!((&cut["version"], &cut["failed"], &cut["installed"]), (&json!("v0.1.0"), &json!(null), &json!("web")));
    assert!(cut["global_sync"].as_str().unwrap().contains("`rolesmith sync --global` failed"), "{cut}");
    assert_eq!(w.host.programs.brew.lock().unwrap().installed["web"], "0.1.0");
    let found = w.finding("rolesmith:global").await.expect("a finding");
    assert!(found["what"].as_str().unwrap().contains("a link at ~/.claude/CLAUDE.md"), "{found}");
    assert_eq!(w.finding_keys().await, ["rolesmith:global"], "the cut itself is no finding");

    // A library's promotion fails to sync too: it is promoted all the same, and syncs once:
    // its cut, with no formula, does not.
    library(&w, "lore").await;
    let n = ran_so_far(&w);
    let landed = w.lands("lore", 1, "a").await;
    let promoted = landed.tick.lines.iter().find(|l| l["promoted"] == "lore").expect("promoted");
    assert!(promoted["global_sync"].is_string(), "{promoted}");
    assert_eq!(w.remote_tip("lore", "main"), w.remote_tip("lore", "proving"), "the base moved");
    let lines = &landed.tick.lines;
    assert!(lines.iter().any(|l| l["cut"] == "lore" && l["installed"].is_null()), "{lines:?}");
    assert_eq!(rolesmith_ran(&w, n), SYNC, "the library's promotion alone syncs");

    // The next trigger syncs again; one that works ends the finding.
    w.host.programs.rolesmith.lock().unwrap().global_refused = None;
    w.app.issue_add("web", "c", "body", false, &[]).await.unwrap();
    w.tick().await;
    let n = ran_so_far(&w);
    let t = w.lands("web", 2, "c").await.tick;
    let cut = t.lines.iter().find(|l| l["cut"] == "web" && l["version"] == "v0.1.1");
    let cut = cut.unwrap_or_else(|| panic!("a cut ran: {:?}", t.lines));
    assert_eq!((&cut["installed"], &cut["global_sync"]), (&json!("web"), &json!(null)), "{cut}");
    assert_eq!(rolesmith_ran(&w, n), SYNC, "web is no library: its cut alone syncs, once");
    assert_eq!(w.finding("rolesmith:global").await, None);
}

#[tokio::test]
async fn a_failed_global_sync_retries_beside_the_ticks_and_clears_without_another_cut_or_promotion() {
    let w = World::new();
    w.host.programs.rolesmith.lock().unwrap().global_refused = Some("connection timed out".into());
    w.checkout("web").await;
    w.kit().await;
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    w.tick().await;
    w.lands("web", 1, "a").await;

    let found = w.finding("rolesmith:global").await.expect("a finding");
    assert!(found["what"].as_str().unwrap().contains("connection timed out"), "{found}");
    assert!(found["fix"].as_str().unwrap().contains("retries it beside the ticks"), "{found}");

    // Rate-limited: ticks before the retry interval run no extra rolesmith sync.
    w.advance(4);
    let n = ran_so_far(&w);
    assert_eq!(w.tick().await.global_sync, None, "not due yet");
    assert!(rolesmith_ran(&w, n).is_empty(), "no rolesmith call before retry interval");

    // Once due, the retry runs beside the ticks without blocking a tick or overlapping itself.
    w.advance(1);
    let (hook, starts, end) = paused();
    {
        let mut rolesmith = w.host.programs.rolesmith.lock().unwrap();
        rolesmith.global_refused = Some("still offline".into());
        rolesmith.during = Some(hook);
    }
    let n = ran_so_far(&w);
    let started = bounded("tick starting retry", w.tick_alone()).await;
    assert_eq!(started.global_sync, Some(json!({ "syncing": true })), "{started:?}");
    bounded("rolesmith starting", starts).await.unwrap();
    assert_eq!(
        bounded("tick while retry runs", w.tick_alone()).await.global_sync,
        None,
        "no overlapping retry while one is in flight"
    );
    assert!(w.app.restart_held(false), "an in-flight retry holds restart until collected");
    let what = w.holds_a_swap().await;
    assert!(what.contains("the global rolesmith sync"), "{what}");

    end.send(()).unwrap();
    bounded("retry ending", w.app.held_ended()).await;
    let collected = w.tick_alone().await;
    assert_eq!(collected.global_sync.as_ref().map(|g| &g["synced"]), Some(&json!(false)), "{collected:?}");
    assert_eq!(rolesmith_ran(&w, n), SYNC);
    let found = w.finding("rolesmith:global").await.expect("still open after a failed retry");
    assert!(found["what"].as_str().unwrap().contains("still offline"), "{found}");

    // Now rolesmith succeeds: still rate-limited until another 5 minutes pass.
    w.host.programs.rolesmith.lock().unwrap().global_refused = None;
    w.advance(4);
    let n = ran_so_far(&w);
    assert_eq!(w.tick().await.global_sync, None, "waits another retry interval after a failed retry");
    assert!(rolesmith_ran(&w, n).is_empty());
    assert!(w.finding("rolesmith:global").await.is_some());

    // Once due again, the green retry clears rolesmith:global with no cut or promotion in between.
    w.advance(1);
    let n = ran_so_far(&w);
    let (cuts, promos) = (w.recorded("CutMade"), w.recorded("Promoted"));
    let t = w.tick().await;
    assert_eq!(t.global_sync, Some(json!({ "synced": true, "failed": null })), "{t:?}");
    assert_eq!(rolesmith_ran(&w, n), SYNC);
    assert_eq!(w.finding("rolesmith:global").await, None);
    assert_eq!((w.recorded("CutMade"), w.recorded("Promoted")), (cuts, promos));

    // Once clear, later ticks run no extra rolesmith sync.
    w.advance(10);
    let n = ran_so_far(&w);
    assert_eq!(w.tick().await.global_sync, None);
    assert!(rolesmith_ran(&w, n).is_empty(), "clear finding runs no extra sync");
}

#[tokio::test]
async fn a_global_sync_retry_waits_out_a_swap_drain_and_clears_after_restart() {
    let w = World::new();
    w.host.programs.rolesmith.lock().unwrap().global_refused = Some("offline".into());
    w.checkout("web").await;
    w.kit().await;
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    w.tick().await;
    w.lands("web", 1, "a").await;
    assert!(w.finding("rolesmith:global").await.is_some());

    // Hold a swap with an in-flight upgrade past `swap_hold_max` so the daemon drains.
    w.running_as(&w.app, "factorium");
    w.app.settings_set(Some("swap_hold_max"), Some(60)).await.unwrap();
    let (hook, starts, end) = paused();
    w.host.programs.brew.lock().unwrap().during = Some(hook);
    let t = w.tick_alone().await;
    assert!(t.upgrade.is_some(), "upgrade started: {t:?}");
    bounded("upgrade starting", starts).await.unwrap();
    w.links_newer("factorium", OPENS);
    w.swap_held("0.1.0").await;
    // Past `swap_hold_max`: draining starts. Then past the 5-minute sync retry interval: still no retry.
    w.advance(2);
    assert_eq!(w.tick_alone().await.restart, None);
    w.host.programs.rolesmith.lock().unwrap().global_refused = None;
    w.advance(5);
    let n = ran_so_far(&w);
    let draining = w.tick_alone().await;
    assert_eq!(draining.global_sync, None, "no global sync retry starts while draining for a swap");
    assert!(rolesmith_ran(&w, n).is_empty());

    // Finish the upgrade so the swap proceeds; a restarted daemon sees the recorded failure and clears it.
    end.send(()).unwrap();
    bounded("upgrade ending", w.app.held_ended()).await;
    assert!(w.tick_alone().await.upgrade.is_some());
    let restarted = w.run();
    let n = ran_so_far(&w);
    let started = restarted.tick().await.unwrap();
    assert_eq!(started.global_sync, Some(json!({ "syncing": true })), "{started:?}");
    bounded("retry ending", restarted.held_ended()).await;
    let cleared = restarted.tick().await.unwrap();
    assert_eq!(cleared.global_sync, Some(json!({ "synced": true, "failed": null })), "{cleared:?}");
    assert_eq!(rolesmith_ran(&w, n), SYNC);
    assert_eq!(w.finding("rolesmith:global").await, None);
}

/// Homebrew unlinks rolesmith's keg before it links the new one: a sync that finds it missing then
/// is that install's, tried again beside the tick, and nothing is recorded of it. Missing with no
/// install under way, it is a finding at once.
#[tokio::test]
async fn a_sync_that_finds_rolesmith_missing_is_tried_again_only_while_brew_installs_it() {
    let w = World::new();
    library(&w, "lore").await;
    w.installed_at_the_first_wait("rolesmith");
    let n = ran_so_far(&w);
    let lines = w.lands("lore", 1, "a").await.tick.lines;
    let promoted = lines.iter().find(|l| l["promoted"] == "lore").expect("promoted");
    assert!(promoted["global_sync"].is_null(), "{promoted}");
    assert_eq!(rolesmith_ran(&w, n), [SYNC[0], SYNC[0], SYNC[1]], "missing once, then synced");
    assert_eq!((w.recorded("GlobalSynced"), w.finding("rolesmith:global").await), (0, None));

    // Past that install: what it linked was made before the next sync began.
    w.advance(1);
    w.app.issue_add("lore", "b", "body", false, &[]).await.unwrap();
    w.tick().await;
    w.host.missing.lock().unwrap().push("rolesmith".into());
    let n = ran_so_far(&w);
    w.lands("lore", 2, "b").await;
    assert_eq!(rolesmith_ran(&w, n), [SYNC[0]], "tried once");
    let found = w.finding("rolesmith:global").await.expect("a finding");
    assert!(found["what"].as_str().unwrap().contains("`rolesmith source update` failed: not found"), "{found}");
}
