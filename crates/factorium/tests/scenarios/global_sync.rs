//! The global sync: after a cut that installs a formula (its tap moved) and after the promotion
//! of a rolesmith library (its roles or `global.md` moved), factorium runs `rolesmith source
//! update && rolesmith sync --global`, so a new tool or role reaches this host's agents. Its
//! failure fails neither move: it is doctor's finding until one works.

use serde_json::json;

use crate::fixture::World;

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
async fn a_cut_that_installs_its_formula_then_syncs_the_global_file_once() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    w.tick().await;
    let n = ran_so_far(&w);
    // Idle once it lands: that tick promotes, then cuts and installs `web`.
    let t = w.lands("web", 1, "a").await.tick;
    let cut = t.lines.iter().find(|l| l["cut"] == "web").expect("a cut ran");
    assert_eq!((&cut["installed"], &cut["global_sync"]), (&json!("web"), &json!(null)), "{cut}");
    assert_eq!(rolesmith_ran(&w, n), SYNC, "web is no library: its cut alone syncs");
}

#[tokio::test]
async fn a_promotion_of_a_library_syncs_the_global_file_once_and_its_cut_with_no_formula_does_not() {
    let w = World::new();
    library(&w, "lore").await;
    let n = ran_so_far(&w);
    let t = w.lands("lore", 1, "a").await.tick;
    assert!(t.lines.iter().any(|l| l["promoted"] == "lore"), "{:?}", t.lines);
    assert!(t.lines.iter().any(|l| l["cut"] == "lore" && l["installed"].is_null()), "{:?}", t.lines);
    assert_eq!(rolesmith_ran(&w, n), SYNC);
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

    // A library's promotion fails to sync too: it is promoted all the same.
    library(&w, "lore").await;
    let landed = w.lands("lore", 1, "a").await;
    let promoted = landed.tick.lines.iter().find(|l| l["promoted"] == "lore").expect("promoted");
    assert!(promoted["global_sync"].is_string(), "{promoted}");
    assert_eq!(w.remote_tip("lore", "main"), w.remote_tip("lore", "proving"), "the base moved");

    // The next trigger syncs again; one that works ends the finding.
    w.host.programs.rolesmith.lock().unwrap().global_refused = None;
    w.app.issue_add("web", "c", "body", false, &[]).await.unwrap();
    w.tick().await;
    let t = w.lands("web", 2, "c").await.tick;
    assert!(t.lines.iter().any(|l| l["cut"] == "web" && l["version"] == "v0.1.1"), "{:?}", t.lines);
    assert_eq!(w.finding("rolesmith:global").await, None);
}
