//! The line's work dirs: each job (a landing, a promotion, a cut, a run of
//! idle work) runs in a backend worktree of its checkout of its own, named and
//! commented with what it is for, and removed once the job ends. A worker's
//! worktree is commented with its issue. A work dir whose job is gone is
//! removed at the next tick, or, holding commits found nowhere else, kept
//! for doctor to name.

use std::path::{Path, PathBuf};

use factorium_host::{Backend, DEFAULT_BACKEND};
use serde_json::{Value, json};

use crate::fixture::{BackendCall, GIB, STUCK, World, bounded, until_file, worker};

/// How the comment of a work dir factorium made ends, before its maker's pid.
const MARK: &str = "factorium removes it when this ends (pid ";

/// The line's work dirs the stand-in backend lists now (one set aside is gone from its path):
/// path, name and comment.
fn line_dirs(w: &World) -> Vec<(PathBuf, String, String)> {
    let made = w.host.programs.backend.made.lock().unwrap();
    let listed = made.iter().filter(|(p, _)| p.exists());
    let line = listed.filter(|(_, (_, c))| c.contains(MARK) || c.contains("factorium kept it"));
    line.map(|(p, (n, c))| (p.clone(), n.clone(), c.clone())).collect()
}

/// `web`, its proving and its base declaring `toml`, `{long}` a command
/// that notes where it runs in `dir/where`, then holds until `dir/release`;
/// and a kit.
async fn declares(w: &World, dir: &Path, toml: &str) {
    let web = w.checkout("web").await;
    w.kit().await;
    let long = format!("pwd -P > {}/where; {}", dir.display(), w.holds(dir));
    let toml = toml.replace("{long}", &long);
    // One commit on both: two by-hand commits differ once a second passes
    // between them, and the base is then no ancestor of proving.
    let by_hand = w.push_by_hand("web", "main", "factorium.toml", &toml);
    w.git(&by_hand, &["push", "-q", "origin", "main:proving"]).unwrap();
    w.git(&web, &["fetch", "-q", "origin"]).unwrap();
}

/// #1 of `web` done, its worker's change committed.
async fn one_done(w: &World) {
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    w.tick_starts().await;
    w.done(&worker(&w.app).await, "a", "x").await;
}

/// Once the job holding at `dir` started: the one work dir of the line,
/// named `name`, its comment saying `about`, and the job running in it.
async fn runs_in_one(w: &World, dir: &Path, name: &str, about: &str) {
    until_file(&dir.join("started")).await;
    let dirs = line_dirs(w);
    assert_eq!(dirs.len(), 1, "one work dir of the line: {dirs:?}");
    let (path, shown, comment) = &dirs[0];
    assert_eq!(shown, name);
    assert!(comment.contains(about) && comment.contains(MARK), "{comment}");
    let ran = std::fs::read_to_string(dir.join("where")).unwrap();
    assert_eq!(Path::new(ran.trim()), path.canonicalize().unwrap(), "the job runs in it");
}

/// The job holding at `dir` let end, and the tick that finishes it: no work
/// dir of the line is left. Answers that tick's lines and landings.
async fn ends_with_none(w: &World, dir: &Path) -> Vec<Value> {
    // Change the backend mid-job. Its work dir still belongs to the original one, and goes
    // with whatever its job left in it.
    let remove = format!("factorium-rex worktree remove --path {} --force", line_dirs(w)[0].0.display());
    w.run().settings_set_given(Some("backend"), Some("factorium-orca")).await.unwrap();
    w.host.ran.lock().unwrap().clear();
    std::fs::write(dir.join("release"), "").unwrap();
    tokio::time::timeout(STUCK, w.app.beside_ended()).await.expect("its steps end");
    let mut t = w.tick_alone().await;
    // Idle work's is set aside beside the ticks too.
    let at_once = line_dirs(w).into_iter().filter(|(_, name, _)| !name.starts_with("idle ")).collect::<Vec<_>>();
    assert_eq!(at_once, Vec::new(), "the work dir is removed once the job ends");
    // Its finish (a push, a cut's tag and install) beside the ticks, then the tick that records it.
    tokio::time::timeout(STUCK, w.app.beside_ended()).await.expect("its finish ends");
    assert_eq!(line_dirs(w), Vec::new(), "no work dir is left");
    t.then(w.tick_alone().await);
    assert!(w.host.ran.lock().unwrap().contains(&remove), "expected {remove}");
    t.lines.into_iter().chain(t.landed).chain(t.idle).collect()
}

#[tokio::test]
async fn a_landing_runs_in_a_work_dir_named_for_its_issue_removed_once_it_lands() {
    let w = World::new();
    let dir = w.dir.join("long");
    declares(&w, &dir, "[gate]\nfast = \"{long}\"\n").await;
    one_done(&w).await;
    w.tick_stacked().await;
    runs_in_one(&w, &dir, "landing web#1", "landing of web#1 (a)").await;
    let did = ends_with_none(&w, &dir).await;
    assert!(did.iter().any(|d| d["landed"] == "web#1"), "{did:?}");
}

#[tokio::test]
async fn a_promotion_runs_in_a_work_dir_named_for_its_tip_removed_once_it_promotes() {
    let w = World::new();
    let dir = w.dir.join("long");
    declares(&w, &dir, "[gate]\nfast = \"true\"\nslow = \"{long}\"\n").await;
    one_done(&w).await;
    w.gated().await;
    let t = w.until_landed().await;
    let landed = t.landed[0]["commit"].as_str().expect("#1 lands").to_string();
    w.ticks_to(&dir.join("started")).await;
    let name = format!("promotion web {}", &landed[..7]);
    runs_in_one(&w, &dir, &name, &format!("promotion of web: its gate run on the proving tip {}", &landed[..7])).await;
    // A directory named as its work dir, no worktree yet: the promotion may be making it.
    let making = w.dir.join("worktrees/promotion-web-17");
    std::fs::create_dir(&making).unwrap();
    w.tick_alone().await;
    assert!(making.exists(), "left while the promotion runs");
    let did = ends_with_none(&w, &dir).await;
    assert!(did.iter().any(|d| d["promoted"] == "web"), "{did:?}");
    assert!(!making.exists(), "swept once no promotion runs");
}

#[tokio::test]
async fn a_cut_runs_in_a_work_dir_named_for_its_version_removed_once_it_is_made() {
    let w = World::new();
    let dir = w.dir.join("long");
    declares(&w, &dir, "[gate]\nfast = \"true\"\n\n[cut]\nsteps = [\"{long}\"]\n").await;
    one_done(&w).await;
    w.gated().await;
    // It lands, then is promoted, each pushed beside the ticks; then its cut starts.
    w.ticks_to(&dir.join("started")).await;
    runs_in_one(&w, &dir, "cut web v0.1.0", "cut of web v0.1.0").await;
    let did = ends_with_none(&w, &dir).await;
    assert!(did.iter().any(|d| d["cut"] == "web" && d["version"] == "v0.1.0"), "{did:?}");
}

#[tokio::test]
async fn idle_work_runs_in_a_work_dir_named_for_its_checkout_removed_once_it_ends() {
    let w = World::new();
    let dir = w.dir.join("long");
    declares(&w, &dir, "[idle]\nsteps = [\"{long}\"]\nevery = 3600\nlimit = 60\n").await;
    let t = w.tick().await;
    assert!(t.idle.iter().any(|v| v["idle"] == "web" && v["started"] == true), "{:?}", t.idle);
    runs_in_one(&w, &dir, "idle web", "idle work of web").await;
    let did = ends_with_none(&w, &dir).await;
    assert!(did.iter().any(|d| d["idle"] == "web" && d["green"] == true), "{did:?}");
}

#[tokio::test]
async fn a_workers_worktree_is_commented_with_its_issue() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    w.app.issue_add("web", "a title", "body", false, &[]).await.unwrap();
    w.tick_starts().await;
    let path = crate::fixture::worktree(&worker(&w.app).await);
    let (name, comment) =
        w.host.programs.backend.made.lock().unwrap().get(&path).cloned().expect("the backend made it");
    assert_eq!(name, "web-1-1");
    assert!(comment.contains("worker on web#1 (a title)") && comment.contains("lands or closes"), "{comment}");
}

#[tokio::test]
async fn a_work_dir_whose_job_is_gone_is_removed_at_the_next_tick_and_one_holding_commits_is_kept() {
    let w = World::new();
    let web = w.checkout("web").await;
    let head = w.git(&web, &["rev-parse", "HEAD"]).unwrap();
    let backend = Backend::new(&*w.host, DEFAULT_BACKEND);
    let gone = format!("a landing. {MARK}999999).");
    let mine = format!("a promotion. {MARK}{}).", std::process::id());
    let left = backend.worktree(&web, "landing web#9", "left-9", &head, &gone).unwrap();
    let asked_by_none = backend.worktree(&web, "promotion web 1234567", "left-p", &head, &mine).unwrap();
    let holding = backend.worktree(&web, "cut web v9.9.9", "left-c", &head, &gone).unwrap();
    w.commit(&holding, "version", "9.9.9");
    w.git(&holding, &["checkout", "-q", "--detach"]).unwrap();
    w.git(&web, &["branch", "-D", "left-c"]).unwrap();
    // With trash unavailable the sweep must replace the cache in place and
    // ask the backend to remove the worktree before the tick returns.
    let slot = w.data().cache(factorium::LineDir::Landing, "web", 0).join("target");
    std::fs::create_dir_all(&slot).unwrap();
    std::fs::write(slot.join("old"), "old").unwrap();
    std::fs::create_dir(left.join("target")).unwrap();
    std::fs::write(left.join("target/new"), "new").unwrap();
    std::fs::write(w.data().trash(), "blocked").unwrap();
    // Its fetch collected: a tick that starts one leaves the checkout's dirs be.
    let t = w.tick_fetched().await;
    assert!(!slot.join("old").exists() && slot.join("new").is_file(), "the new cache replaced the old one");
    assert!(w.host.programs.backend.removed.lock().unwrap().contains(&left), "the backend removed the tree");
    let removed: Vec<_> = t.work_dirs.iter().filter(|d| d["removed"] == true).map(|d| d["work_dir"].clone()).collect();
    assert_eq!(removed, ["landing web#9", "promotion web 1234567"], "{:?}", t.work_dirs);
    assert!(!left.exists() && !asked_by_none.exists());
    assert!(holding.exists(), "kept: it holds a commit found nowhere else");
    let dirs = line_dirs(&w);
    assert_eq!(dirs.len(), 1, "{dirs:?}");
    assert!(dirs[0].2.ends_with("factorium kept it, as it holds commits found nowhere else."), "{dirs:?}");
    let finding = w.finding(&format!("work_dir:{}", holding.display())).await;
    assert!(finding.as_ref().is_some_and(|f| f.to_string().contains("cut web v9.9.9")), "{finding:?}");
    // The next tick leaves it be.
    assert_eq!(w.tick_alone().await.work_dirs, Vec::<Value>::new());
    assert!(holding.exists());
}

#[tokio::test]
async fn a_work_dir_left_with_an_untracked_file_is_removed_its_changes_discarded() {
    let w = World::new();
    let web = w.checkout("web").await;
    let head = w.git(&web, &["rev-parse", "HEAD"]).unwrap();
    let backend = Backend::new(&*w.host, DEFAULT_BACKEND);
    let left = backend.worktree(&web, "landing web#9", "left-9", &head, &format!("a landing. {MARK}999999).")).unwrap();
    // What a gate left behind, and no trash: the backend removes the tree where it is.
    std::fs::write(left.join("stray"), "left by a gate").unwrap();
    std::fs::write(left.join("a"), "changed by a gate").unwrap();
    std::fs::write(w.data().trash(), "blocked").unwrap();
    // As factorium-rex, the backend refuses a tree with changes unless told to discard them.
    assert!(backend.remove(&left, factorium_host::Changes::Keep).is_err() && left.exists());
    let t = w.tick_alone().await;
    let removed: Vec<_> = t.work_dirs.iter().filter(|d| d["removed"] == true).map(|d| d["work_dir"].clone()).collect();
    assert_eq!(removed, ["landing web#9"], "{:?}", t.work_dirs);
    assert!(!left.exists());
}

/// Only another being made at its path leaves a work dir to a later tick unsaid: a placement that
/// fails otherwise is named each tick.
#[tokio::test]
async fn a_work_dir_left_whose_placement_cannot_be_locked_is_kept_and_named_with_why() {
    let w = World::new();
    let web = w.checkout("web").await;
    let head = w.git(&web, &["rev-parse", "HEAD"]).unwrap();
    let gone = format!("a landing. {MARK}999999).");
    let left = Backend::new(&*w.host, DEFAULT_BACKEND).worktree(&web, "landing web#9", "left-9", &head, &gone).unwrap();
    let placement = w.data().made_in(factorium::LineDir::Landing, "web");
    std::fs::create_dir_all(&placement).unwrap();
    let t = w.tick_alone().await;
    let why = t.work_dirs.iter().find(|d| d["work_dir"] == "landing web#9").and_then(|d| d["error"].as_str());
    assert!(why.is_some_and(|e| e.contains(&placement.display().to_string())), "{:?}", t.work_dirs);
    assert!(left.exists());
}

#[tokio::test]
async fn a_file_unchanged_since_the_last_landing_keeps_its_mtime_in_the_next_ones_work_dir_a_changed_one_is_new() {
    let w = World::new();
    let seen = w.dir.join("seen");
    w.checkout("web").await;
    w.kit().await;
    // The fast gate notes the mtimes of the declaration (unchanged) and of what #2 changes.
    // GNU's `stat -c`, else BSD's `stat -f` (GNU reads `-f` as the file system's).
    let gate = format!(
        "m() {{ stat -c %.9Y \"$1\" 2>/dev/null || stat -f %Fm \"$1\" 2>/dev/null; }}; m factorium.toml >> {0}; m a >> {0}; true",
        seen.display()
    );
    w.land_by_hand("web", "factorium.toml", &format!("[gate]\nfast = {gate:?}\n"));
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    w.tick_starts().await;
    w.lands("web", 1, "a").await;
    let first: Vec<String> = std::fs::read_to_string(&seen).unwrap().lines().map(str::to_string).collect();
    std::fs::remove_file(&seen).unwrap();
    // Past the mtimes' resolution: a file checked out anew would read as newer.
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    w.app.issue_add("web", "b", "body", false, &[]).await.unwrap();
    w.tick_starts().await;
    w.done(&w.worker_on("web", 2).await, "a", "changed").await;
    assert_eq!(w.tick().await.landed[0]["landed"], "web#2");
    let second: Vec<String> = std::fs::read_to_string(&seen).unwrap().lines().map(str::to_string).collect();
    assert_eq!(first[0], second[0], "unchanged: its mtime as the last landing left it");
    let mtime = |s: &str| s.parse::<f64>().unwrap();
    assert!(mtime(&second[1]) > mtime(&first[1]) + 1.0, "changed: new ({first:?} then {second:?})");
    // Both at one path, made as `landing web`, as a build cache holds absolute paths.
    let removed = w.host.programs.backend.removed.lock().unwrap().clone();
    let landings: Vec<_> = removed.iter().filter(|p| p.ends_with("landing-web")).collect();
    assert_eq!(landings.len(), 2, "{removed:?}");
}

#[tokio::test]
async fn a_step_that_reads_target_release_after_cargo_build_release_passes_in_a_landings_work_dir() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    let manifest = "[package]\nname = \"web\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[[bin]]\nname = \"web\"\npath = \"main.rs\"\n";
    w.land_by_hand("web", "Cargo.toml", manifest);
    w.land_by_hand("web", "main.rs", "fn main() { println!(\"built\"); }\n");
    w.land_by_hand("web", ".gitignore", "/target\n");
    // As slimfit's and the release scripts' gates read a build: at `target/`, no CARGO_TARGET_DIR.
    let gate = r#"test -z "$CARGO_TARGET_DIR" && cargo build --release -q && ./target/release/web | grep -q built"#;
    w.land_by_hand("web", "factorium.toml", &format!("[gate]\nfast = '{gate}'\nfast_limit = 300\n"));
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    w.tick_starts().await;
    w.lands("web", 1, "a").await;
    let kept = w.data().cache(factorium::LineDir::Landing, "web", 0).join("target/release/web");
    assert!(kept.is_file(), "the build is kept in the cache once the work dir goes");
    // The next landing's work dir has it back as its `target`.
    w.app.issue_add("web", "b", "body", false, &[]).await.unwrap();
    w.tick_starts().await;
    w.lands("web", 2, "b").await;
    assert!(kept.is_file());
}

/// What the backend says when the path of the name `slug` is taken.
fn no_path(slug: &str) -> String {
    format!("worktrees/{slug}' already exists")
}

#[tokio::test]
async fn a_checkout_whose_work_dir_cannot_be_made_stops_no_other_and_doctor_names_it() {
    let w = World::new();
    w.checkout("web").await;
    w.checkout("api").await;
    w.kit().await;
    for c in ["web", "api"] {
        w.app.issue_add(c, "a", "body", false, &[]).await.unwrap();
        w.tick().await;
    }
    for c in ["web", "api"] {
        w.done(&w.worker_on(c, 1).await, "a", "x").await;
    }
    let taken = w.names_taken("landing-web");
    // Both are merged beside the ticks; the next tick finds web's had no work dir.
    w.tick_fetched().await;
    assert!(w.app.landing_motion(None).until_stacked().await);
    w.app.issue_add("api", "b", "body", false, &[]).await.unwrap();
    let t = w.tick_starts().await;
    let line = t.line().expect("logged");
    assert!(line.contains(&no_path("landing-web")), "in the tick's record: {line}");
    assert_eq!(t.started.as_ref().map(|s| s["issue"].clone()), Some("api#2".into()), "{t:?}");
    let doctor = w.doctor().await;
    let landing = doctor["landing"].as_array().unwrap();
    let api = landing.iter().find(|l| l["issue"] == "api#1").expect("api#1 is landing");
    assert_eq!(api["stack"]["depth"], 1, "its gate is asked for in the same tick: {api}");
    let found = w.finding("failing:web").await.expect("doctor names web");
    let what = found["what"].as_str().unwrap();
    assert!(what.contains("web") && what.contains("landing") && what.contains(&no_path("landing-web")), "{what}");
    assert_eq!(w.finding("failing:api").await, None);

    // While it is tried again beside the ticks, it stands.
    let mut t = w.tick_alone().await;
    assert!(w.finding("failing:web").await.is_some(), "it stands while the next try runs");
    if t.landed.is_empty() {
        t = w.until_landed().await;
    }
    assert_eq!(t.landed[0]["landed"], "api#1", "{:?}", t.landed);

    // It stands too beside a failure of api's own, each tick's: one of two ticks tries web again.
    w.done(&w.worker_on("api", 2).await, "b", "x").await;
    let (remote, away) = (w.dir.join("remotes/api.git"), w.dir.join("remotes/away.git"));
    std::fs::rename(&remote, &away).unwrap();
    // api#2 may be stacked yet on what was fetched before.
    w.until(async || {
        w.app.landing_motion(None).until_stacked().await;
        w.tick_fetched().await;
        w.finding("failing:api").await.is_some()
    })
    .await;
    for _ in 0..2 {
        w.app.landing_motion(None).until_stacked().await;
        w.tick_fetched().await;
        let keys = w.finding_keys().await;
        assert!(["failing:api", "failing:web"].iter().all(|k| keys.iter().any(|f| f == k)), "{keys:?}");
    }
    std::fs::rename(&away, &remote).unwrap();

    std::fs::remove_dir_all(&taken).unwrap();
    // api#2 may land before it.
    while !w.until_landed().await.landed.iter().any(|l| l["landed"] == "web#1") {}
    assert_eq!(w.finding("failing:web").await, None, "gone once its landing is stacked");
}

#[tokio::test]
async fn idle_work_whose_work_dir_cannot_be_made_lets_the_next_checkouts_start() {
    let w = World::new();
    w.kit().await;
    for c in ["api", "web"] {
        let path = w.checkout(c).await;
        let _ = std::fs::remove_dir_all(w.dir.join("by-hand"));
        w.land_by_hand(c, "factorium.toml", "[idle]\nsteps = [\"true\"]\nevery = 3600\nlimit = 60\n");
        w.git(&path, &["fetch", "-q", "origin"]).unwrap();
    }
    w.names_taken("idle-api");
    let t = w.tick().await;
    assert!(t.idle.iter().any(|v| v["idle"] == "web" && v["started"] == true), "{t:?}");
    let found = w.finding("failing:api").await.expect("doctor names api");
    assert!(found["what"].as_str().unwrap().contains(&no_path("idle-api")), "{found}");
}

/// A work dir the backend made but will not name for its job is removed, and its job does not
/// run there: doctor names why.
#[tokio::test]
async fn a_work_dir_the_backend_will_not_name_is_removed_and_its_job_does_not_start() {
    let w = World::new();
    w.kit().await;
    let path = w.checkout("api").await;
    w.land_by_hand("api", "factorium.toml", "[idle]\nsteps = [\"true\"]\nevery = 3600\nlimit = 60\n");
    w.git(&path, &["fetch", "-q", "origin"]).unwrap();
    *w.host.programs.backend.refuse_name.lock().unwrap() = true;
    let t = w.tick().await;
    assert!(!t.idle.iter().any(|v| v["idle"] == "api" && v["started"] == true), "{t:?}");
    let found = w.finding("failing:api").await.expect("doctor names api");
    assert!(found["what"].as_str().unwrap().contains("no such worktree"), "{found}");
    let removed = w.host.programs.backend.removed.lock().unwrap().clone();
    assert!(removed.iter().any(|p| p.to_string_lossy().contains("idle-api")), "{removed:?}");
    assert!(line_dirs(&w).is_empty(), "{:?}", line_dirs(&w));
}

#[tokio::test]
async fn a_tick_that_starts_several_work_dirs_lists_the_backend_s_worktrees_for_none_of_them() {
    let w = World::new();
    w.kit().await;
    let dir = w.dir.join("long");
    std::fs::create_dir_all(&dir).unwrap();
    let names = ["api", "doc", "web"];
    for c in names {
        let path = w.checkout(c).await;
        let _ = std::fs::remove_dir_all(w.dir.join("by-hand"));
        let toml = format!("[gate]\nfast = \"true\"\nslow = \"{}\"\n", w.holds(&dir));
        w.land_by_hand(c, "factorium.toml", &toml);
        // On its base only, pushed by hand: a base moved outside factorium is promoted at once.
        w.push_by_hand(c, "main", "a.txt", "a");
        w.git(&path, &["fetch", "-q", "origin"]).unwrap();
    }
    let lists = || w.host.programs.backend.lists.load(std::sync::atomic::Ordering::SeqCst);
    // Each work dir's making waits for its path, held here: what the tick lists meanwhile is its own.
    let kind = factorium::LineDir::Promotion;
    std::fs::create_dir_all(w.data().line(kind)).unwrap();
    let held = names.map(|c| std::fs::File::create(w.data().made_in(kind, c)).unwrap());
    held.iter().for_each(|f| f.lock_shared().unwrap());
    let before = lists();
    w.tick_fetched().await;
    assert_eq!(lists() - before, 2, "one listing the sweep's, one the look's");
    drop(held);
    bounded("the work dirs made", w.app.held_ended()).await;
    assert_eq!(line_dirs(&w).len(), names.len(), "a promotion's work dir for each: {:?}", line_dirs(&w));
    std::fs::write(dir.join("release"), "").unwrap();
}

/// A tick's shared listing of the worktrees keeps every one it holds: `api`'s promotion making a
/// work dir, then ending it (its base does not merge), drops none but its own, so `web`'s
/// promotion, its gate waiting its turn, takes the work dir it made the tick before.
#[tokio::test]
async fn a_work_dir_made_and_ended_in_a_tick_leaves_the_one_a_later_job_takes_again() {
    let w = World::new();
    w.two_at_work().await;
    w.done(&w.worker_on("web", 1).await, "a", "a").await;
    assert_eq!(w.tick().await.landed[0]["landed"], "web#1");
    let web = |w: &World| -> Vec<PathBuf> {
        line_dirs(w).into_iter().filter(|(_, n, _)| n.starts_with("promotion web")).map(|(p, ..)| p).collect()
    };
    w.while_busy(async {
        w.advance(31);
        w.tick().await;
        let before = web(&w);
        assert_eq!(before.len(), 1, "its gate waits its turn in a work dir: {:?}", line_dirs(&w));
        // `api`, listed before `web`: its base moved outside factorium conflicts with its proving.
        w.checkout("api").await;
        w.push_by_hand("api", "proving", "a", "ours");
        w.push_by_hand("api", "main", "a", "theirs");
        let t = w.tick().await;
        let red = t.lines.iter().find(|l| l["promotion"] == "api").unwrap_or_else(|| panic!("{:?}", t.lines));
        assert!(red["red"].as_str().unwrap().contains("conflicts in: a"), "{red}");
        assert_eq!(web(&w), before, "web's gate takes its work dir again: {:?}", line_dirs(&w));
    })
    .await;
}

#[tokio::test]
async fn a_queued_promotion_takes_the_new_proving_tip_in_its_one_work_dir() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    let by_hand = w.push_by_hand("web", "proving", "next", "first");
    let first = w.remote_tip("web", "proving");
    let cache = w.data().cache(factorium::LineDir::Promotion, "web", 0).join("target");
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(cache.join("kept"), "cached").unwrap();
    let tip = w
        .while_busy(async {
            until_made(&w).await;
            assert!(w.queued_entry("slow gate of web").await["started_at"].is_null());
            let path = w.dir.join("worktrees/promotion-web");
            assert_eq!(promotion_dirs(&w), [(path.clone(), first.clone())]);
            let mtime = || std::fs::metadata(path.join("README")).unwrap().modified().unwrap();
            let was = mtime();
            w.commit(&by_hand, "next", "second");
            let second = w.git(&by_hand, &["rev-parse", "HEAD"]).unwrap();
            // Going back to the first tip must reset the dir again. The tag keeps the
            // second commit reachable so the sweep need not keep the dir for it.
            for tip in [&second, &first, &second] {
                w.git(&by_hand, &["push", "-q", "origin", &format!("+{tip}:proving"), "HEAD:refs/tags/second"])
                    .unwrap();
                w.advance(1);
                let t = until_made(&w).await;
                assert!(t.failed.is_empty(), "{:?}", t.failed);
                assert_eq!(w.finding("failing:web").await, None);
                assert_eq!(promotion_dirs(&w), [(path.clone(), tip.clone())]);
                assert_eq!(w.git(&path, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap(), "HEAD");
                let (_, name, comment) = &line_dirs(&w)[0];
                assert_eq!(name, &format!("promotion web {}", &tip[..7]));
                assert!(comment.contains(&format!("proving tip {}", &tip[..7])), "{comment}");
                assert_eq!(mtime(), was);
                assert!(path.join("target/kept").is_file());
            }
            second
        })
        .await;
    let t = w.tick().await;
    assert!(t.lines.iter().any(|l| l["promoted"] == "web" && l["tip"] == tip), "{t:?}");
    assert_eq!(w.remote_tip("web", "main"), tip);
    assert_eq!(w.recorded("CheckoutsFailed"), 0);
    assert!(cache.join("kept").is_file());
}

#[tokio::test]
async fn a_cut_whose_base_moved_leaves_a_private_commit_in_its_old_work_dir() {
    let w = World::new();
    let web = w.checkout("web").await;
    let base = w.remote_tip("web", "main");
    // The queued cut still has the same version and pid. Only its comment names the old base.
    let comment = format!("cut of web v0.1.0 from its base {}. {MARK}{}).", &base[..7], std::process::id());
    let dir = Backend::new(&*w.host, DEFAULT_BACKEND)
        .worktree(&web, "cut web v0.1.0", "factorium-line/cut-web", &base, &comment)
        .unwrap();
    w.git(&dir, &["switch", "--detach"]).unwrap();
    w.commit(&dir, "mine", "keep this");

    w.push_by_hand("web", "proving", "next", "new base");
    w.app.promote("web").await.unwrap();
    assert_eq!(w.app.cut("web").await.unwrap_err().code, "work_dir_busy");
    assert_eq!(w.git(&dir, &["show", "HEAD:mine"]).unwrap(), "keep this");
}

#[tokio::test]
async fn a_promotion_leaves_another_process_s_work_dir_at_its_own_tip() {
    let w = World::new();
    let web = w.checkout("web").await;
    w.kit().await;
    let old = w.remote_tip("web", "proving");
    w.host.running.lock().unwrap().push(999999);
    let other = Backend::new(&*w.host, DEFAULT_BACKEND)
        .worktree(&web, "promotion web old", "other", &old, &format!("another promotion. {MARK}999999)."))
        .unwrap();
    w.push_by_hand("web", "proving", "next", "new");
    let t = w.tick().await;
    assert!(t.lines.iter().any(|l| l["promoted"] == "web"), "{t:?}");
    assert_eq!(promotion_dirs(&w), [(other, old)]);
}

/// A cut waits for room over several ticks. The second of its checkout, so its files get back the
/// mtimes the first left.
#[tokio::test]
async fn a_cut_waiting_its_turn_keeps_its_work_dir_as_made_until_its_base_moves() {
    use std::os::unix::fs::MetadataExt;
    let w = World::new();
    let saw = w.dir.join("saw");
    let toml = format!("[gate]\nfast = \"true\"\n\n[cut]\nsteps = [\"cat moved >> {0}; ls >> {0}\"]\n", saw.display());
    declares(&w, &w.dir.join("long"), &toml).await;
    one_done(&w).await;
    w.ticks_to(&saw).await;
    bounded("its record", async { while !w.tick().await.lines.iter().any(|l| l["cut"] == "web") {} }).await;
    std::fs::remove_file(&saw).unwrap();
    // #3 keeps working: the daemon promotes and cuts only once the bound passed.
    w.app.settings_set(Some("silent_bound"), Some(1_000_000)).await.unwrap();
    for title in ["b", "c"] {
        w.app.issue_add("web", title, "body", false, &[]).await.unwrap();
        w.tick().await;
    }
    w.worker_on("web", 3).await;
    w.done(&w.worker_on("web", 2).await, "b", "x").await;
    assert_eq!(w.until_landed().await.landed[0]["landed"], "web#2");
    assert_eq!(w.run().promote("web").await.unwrap()["promoted"], "web");
    let cut = || line_dirs(&w).into_iter().find(|(_, n, _)| n == "cut web v0.1.1").map(|(p, ..)| p);
    let ctime = |at: &Path| {
        let m = std::fs::metadata(at.join("a")).unwrap();
        (m.ctime(), m.ctime_nsec())
    };
    w.while_busy(async {
        w.advance(24 * 60 + 1);
        bounded("its cut asked for", async {
            while cut().is_none() {
                w.tick().await;
            }
        })
        .await;
        let at = cut().unwrap();
        let set = ctime(&at);
        // What a checkout would put back, and a clean remove.
        std::fs::write(at.join("README"), "changed").unwrap();
        std::fs::write(at.join("stray"), "x").unwrap();
        w.host.ran.lock().unwrap().clear();
        for _ in 0..3 {
            w.tick().await;
        }
        assert_eq!(cut().as_ref(), Some(&at));
        assert_eq!(std::fs::read_to_string(at.join("README")).unwrap(), "changed", "no checkout while it waits");
        assert!(at.join("stray").exists(), "no clean while it waits");

        // Its base moves: the same dir, reset to it, what lay there gone.
        w.land_by_hand("web", "moved", "to here\n");
        bounded("its reset", async {
            while !at.join("moved").exists() {
                w.tick().await;
            }
        })
        .await;
        assert_eq!(cut().as_ref(), Some(&at));
        let base = w.remote_tip("web", "main");
        let shown = || line_dirs(&w).into_iter().find(|(p, ..)| p == &at).unwrap();
        let (_, _, comment) = shown();
        assert!(comment.contains(&format!("from its base {}", &base[..7])), "{comment}");
        assert!(!at.join("stray").exists(), "a clean tree");
        assert_ne!(std::fs::read_to_string(at.join("README")).unwrap(), "changed", "a clean tree");
        // Another cut tags the previous base. Only the version changes this time.
        w.git(&w.dir.join("remotes/web.git"), &["tag", "v0.1.1", "main^"]).unwrap();
        let t = until_made(&w).await;
        assert!(t.failed.is_empty(), "{:?}", t.failed);
        let (_, name, comment) = shown();
        assert_eq!(name, "cut web v0.1.2");
        assert!(comment.contains("cut of web v0.1.2"), "{comment}");
        let ran = w.host.ran.lock().unwrap().clone();
        assert!(!ran.iter().any(|r| r.contains("worktree create")), "made once: {ran:?}");
        assert_eq!(ctime(&at), set, "a file that holds its kept mtime is not touched");
    })
    .await;
    w.ticks_to(&saw).await;
    bounded("its record", async { while !w.tick().await.lines.iter().any(|l| l["cut"] == "web") {} }).await;
    let saw = std::fs::read_to_string(&saw).unwrap();
    assert!(saw.starts_with("to here\n") && !saw.contains("stray"), "it runs at the new base: {saw}");
}

/// `web`, whose base ignores `.slimfit/out/`, one landing landed: where its work dir was.
async fn landed_once(w: &World) -> PathBuf {
    let web = w.checkout("web").await;
    w.kit().await;
    let by_hand = w.push_by_hand("web", "main", ".gitignore", ".slimfit/out/\n");
    w.git(&by_hand, &["push", "-q", "origin", "main:proving"]).unwrap();
    w.git(&web, &["fetch", "-q", "origin"]).unwrap();
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    w.tick().await;
    w.lands("web", 1, "a").await;
    let at = w.dir.join("worktrees/landing-web");
    assert!(w.host.programs.backend.removed.lock().unwrap().contains(&at) && !at.exists(), "removed once it landed");
    at
}

/// A process its gate left running writes `file` at the path of a work dir removed, `at`.
fn comes_back(at: &Path, file: &str) {
    let file = at.join(file);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, "x").unwrap();
}

#[tokio::test]
async fn a_removed_work_dir_whose_path_comes_back_with_only_ignored_files_is_swept() {
    let w = World::new();
    let at = landed_once(&w).await;
    let numbered = at.with_file_name("landing-web-2-17");
    for d in [&at, &numbered] {
        comes_back(d, ".slimfit/out/a.profraw");
    }
    let t = w.tick_alone().await;
    assert!(!at.exists() && !numbered.exists(), "{:?}", t.work_dirs);
    let removed: Vec<_> = t.work_dirs.iter().filter(|d| d["removed"] == true).map(|d| d["path"].clone()).collect();
    assert_eq!(removed, [at.display().to_string(), numbered.display().to_string()], "{:?}", t.work_dirs);
}

#[tokio::test]
async fn a_leftover_that_holds_a_file_not_ignored_is_named_and_a_live_worktree_or_another_name_is_left() {
    let w = World::new();
    let at = landed_once(&w).await;
    comes_back(&at, ".slimfit/out/a.profraw");
    comes_back(&at, ".slimfit/notes.txt");
    // A worktree of the repo the backend does not list, all its own files ignored or tracked.
    let live = at.with_file_name("landing-web-2");
    w.git(&w.dir.join("repos/web"), &["worktree", "add", "-q", "--detach", &live.to_string_lossy()]).unwrap();
    // Not named as a work dir is, or named as one of `web-3`, whose ignore rules are its own.
    w.checkout("web-3").await;
    let others =
        ["landing-web-old", "landing-webby", "landing-web-2-3-4", "landing-web-3"].map(|n| at.with_file_name(n));
    others.iter().for_each(|d| comes_back(d, ".slimfit/out/a.profraw"));
    let t = w.tick_alone().await;
    assert_eq!(t.work_dirs, Vec::<Value>::new());
    assert!(at.join(".slimfit/out/a.profraw").exists(), "left whole");
    assert!(live.join("README").exists() && others.iter().all(|d| d.exists()));
    let keys: Vec<String> = w.finding_keys().await.into_iter().filter(|k| k.starts_with("work_dir:")).collect();
    assert_eq!(keys, [format!("work_dir:{}", at.display())]);
    let found = w.finding(&keys[0]).await.unwrap();
    assert!(found["what"].as_str().unwrap().contains(".slimfit/notes.txt"), "{found}");
}

/// One with a directory nobody may read may hold anything: it is left, its finding saying why.
#[tokio::test]
async fn a_leftover_that_cannot_be_read_is_left_and_named_with_why() {
    let w = World::new();
    let at = landed_once(&w).await;
    comes_back(&at, ".slimfit/out/a.profraw");
    let mode = |m| std::fs::set_permissions(at.join(".slimfit"), std::os::unix::fs::PermissionsExt::from_mode(m));
    mode(0o000).unwrap();
    let t = w.tick_alone().await;
    let found = w.finding(&format!("work_dir:{}", at.display())).await;
    mode(0o755).unwrap();
    assert_eq!(t.work_dirs, Vec::<Value>::new());
    assert!(at.join(".slimfit/out/a.profraw").exists(), "left whole");
    let what = found.expect("a finding")["what"].to_string();
    assert!(what.contains("what it holds cannot be judged: ") && what.contains("Permission denied"), "{what}");
}

/// What a process its gate left running wrote at the next landing's path, no `.git` in it, holds up
/// no landing: another number is taken in the same tick, and what is there is left as it is.
#[tokio::test]
async fn a_landing_whose_path_a_leftover_takes_is_stacked_in_the_same_tick_at_another_number() {
    let w = World::new();
    let at = landed_once(&w).await;
    w.app.issue_add("web", "b", "body", false, &[]).await.unwrap();
    w.tick_starts().await;
    w.done(&w.worker_on("web", 2).await, "b", "x").await;
    // One git does not ignore: the sweep leaves it too.
    comes_back(&at, "notes.txt");
    let t = w.tick().await;
    assert!(t.failed.is_empty(), "{:?}", t.failed);
    assert_eq!(t.landed[0]["landed"], "web#2", "{:?}", t.landed);
    assert!(at.join("notes.txt").exists(), "left whole");
    let removed = w.host.programs.backend.removed.lock().unwrap().clone();
    assert!(removed.contains(&at.with_file_name("landing-web-1-2")), "{removed:?}");
}

/// What is in the data directory's trash now: ended work dirs whose files wait to be deleted.
fn trash(w: &World) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(w.data().trash()).into_iter().flatten().flatten();
    entries.map(|e| e.path()).collect()
}

/// The backend's `call` on a tree whose dir is `named` holds until the scenario sends on
/// what this answers, or drops it; the other, what it was called with once it starts.
pub(crate) fn backend_held(
    w: &World,
    call: BackendCall,
    named: &'static str,
) -> (std::sync::mpsc::Receiver<String>, std::sync::mpsc::Sender<()>) {
    let (started, starts) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let released = std::sync::Mutex::new(released);
    w.host.programs.backend.on(call, move |sel: &str| {
        if sel.contains(named) {
            let _ = started.send(sel.to_string());
            let _ = released.lock().unwrap().recv();
        }
    });
    (starts, release)
}

/// A landing merges on its own thread.
/// It must wait for the path there, without a tick having to retry the merge.
#[tokio::test]
async fn a_landing_waits_for_its_work_dir_while_ticks_go_on() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    one_done(&w).await;
    // Hold the shared lock of a previous landing's backend removal.
    let kind = factorium::LineDir::Landing;
    std::fs::create_dir_all(w.data().line(kind)).unwrap();
    let removal = std::fs::File::create_new(w.data().made_in(kind, "web")).unwrap();
    removal.lock_shared().unwrap();
    w.tick_fetched().await;
    let merge = w.app.landing_motion(Some("web"));
    w.tick_fetched().await;
    assert_eq!(merge.running(), 1, "the original merge is still waiting");
    assert!(line_dirs(&w).is_empty());
    drop(removal);
    // No further tick: that same merge must now have the worker's change.
    assert!(bounded("the waiting merge", merge.until_stacked()).await);
    let dirs = line_dirs(&w);
    assert_eq!(dirs.len(), 1, "{dirs:?}");
    assert_eq!(std::fs::read_to_string(dirs[0].0.join("a")).unwrap(), "x");
}

/// A promotion's work dir is made beside the ticks. While a removal holds its path, that waits
/// there: no tick does, and nothing failed.
#[tokio::test]
async fn ticks_go_on_while_a_promotion_waits_for_the_path_the_backend_still_holds() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    let dir = w.dir.join("slow");
    w.land_by_hand("web", "factorium.toml", &format!("[gate]\nfast = \"true\"\nslow = \"{}\"\n", w.holds(&dir)));
    one_done(&w).await;
    let kind = factorium::LineDir::Promotion;
    std::fs::create_dir_all(w.data().line(kind)).unwrap();
    let removal = std::fs::File::create_new(w.data().made_in(kind, "web")).unwrap();
    removal.lock_shared().unwrap();
    w.gated().await;
    w.until_landed().await;
    for _ in 0..2 {
        let busy = bounded("a tick", w.tick_fetched()).await;
        assert!(busy.failed.is_empty() && busy.lines.is_empty(), "{:?} {:?}", busy.failed, busy.lines);
    }
    assert!(!line_dirs(&w).iter().any(|(p, ..)| p.to_string_lossy().contains("promotion")), "none is made there");
    drop(removal);
    w.ticks_to(&dir.join("started")).await;
    std::fs::write(dir.join("release"), "").unwrap();
    bounded("the promotion's gate ending", w.app.held_ended()).await;
}

/// The tick that starts a move's work dir beside the ticks, and once that is made, the one that
/// asks for its turn there: what they did, as one.
async fn until_made(w: &World) -> factorium::Tick {
    let mut t = w.tick_fetched().await;
    bounded("its work dir made", w.app.held_ended()).await;
    t.then(w.tick_fetched().await);
    t
}

/// `web` with #1 done, its line about to make a work dir of `kind` (a promotion's or a cut's), and
/// `on_name` called as the backend, which has made it, is to name it: never on the ticks' thread,
/// which a tick that made it itself would hold, the scenario's own time limits with it.
async fn makes_a_work_dir(kind: &str, on_name: impl FnMut() + Send + 'static) -> World {
    let w = World::new();
    declares(&w, &w.dir.join("long"), "[gate]\nfast = \"true\"\nslow = \"true\"\n\n[cut]\nsteps = [\"true\"]\n").await;
    one_done(&w).await;
    let (at, mut on_name, ticks) = (format!("{kind}-web"), on_name, std::thread::current().id());
    w.host.programs.backend.on(BackendCall::Name, move |path: &str| {
        if path.ends_with(&at) {
            assert_ne!(std::thread::current().id(), ticks, "a tick makes {at} itself");
            on_name();
        }
    });
    w
}

/// Seen 2026-12-27: a promotion's work dir, a worktree of 56,056 files, took 62 s of a 65 s tick.
/// It is made beside the ticks, as a cut's is: each tick meanwhile is quick, starts no other, and
/// its sweep leaves the half-made one be; one by hand is refused; and it goes on once it is there.
#[tokio::test]
async fn ticks_stay_quick_while_a_promotion_s_or_a_cut_s_work_dir_is_made_and_it_goes_on_once_it_is_there() {
    for (kind, mv, did) in [("promotion", "promote", "promoted"), ("cut", "cut", "cut")] {
        let (started, starts) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let w = makes_a_work_dir(kind, move || {
            let _ = started.send(());
            let _ = released.recv_timeout(STUCK);
        })
        .await;
        bounded("its work dir being made", async {
            while starts.try_recv().is_err() {
                assert!(!w.tick_fetched().await.slow, "{kind}");
                tokio::time::sleep(crate::fixture::LOOK).await;
            }
        })
        .await;
        let half = w.dir.join(format!("worktrees/{kind}-web"));
        for _ in 0..3 {
            w.clock.advance(30_000);
            let t = bounded("a tick", w.tick_fetched()).await;
            assert!(!t.slow && t.failed.is_empty(), "{kind}: {t:?}");
            assert!(half.exists(), "{kind}: the sweep leaves it: {:?}", t.work_dirs);
        }
        let moving = w.doctor().await["moving"].clone();
        assert_eq!((&moving[0]["move"], &moving[0]["phase"]), (&json!(mv), &json!("making")), "{moving}");
        let cli = w.run();
        let by_hand = if kind == "cut" { cli.cut("web").await } else { cli.promote("web").await }.unwrap();
        assert!(
            by_hand["why"].as_str().unwrap().starts_with(&format!("a {kind} of web runs: the daemon's")),
            "{by_hand}"
        );
        drop(release);
        bounded("it going on", async { while !w.tick().await.lines.iter().any(|l| l[did] == "web") {} }).await;
        let ran = w.host.ran.lock().unwrap().join("\n");
        assert_eq!(ran.matches(&format!("--name {kind} web --branch")).count(), 1, "{kind}: made once");
    }
}

/// A daemon that dies while the backend makes a promotion's or a cut's work dir leaves it half
/// made, at the path and on the branch the next one's takes: swept, it holds none up.
#[tokio::test]
async fn a_daemon_that_died_while_a_move_s_work_dir_was_made_holds_up_no_later_one() {
    for (kind, did) in [("promotion", "promoted"), ("cut", "cut")] {
        let (died, dies) = std::sync::mpsc::channel();
        let mut w = makes_a_work_dir(kind, move || {
            let _ = died.send(());
            panic!("the daemon dies");
        })
        .await;
        bounded("its work dir being made", async {
            while dies.try_recv().is_err() {
                w.tick_fetched().await;
                tokio::time::sleep(crate::fixture::LOOK).await;
            }
        })
        .await;
        w.host.programs.backend.off(BackendCall::Name);
        let half = w.dir.join(format!("worktrees/{kind}-web"));
        // The next daemon's pid is another: the one that made it is dead.
        let dead = format!("half made. {MARK}999999).");
        Backend::new(&*w.host, DEFAULT_BACKEND).comment(&half, &dead).unwrap();
        w.app = w.run();
        bounded("the next daemon's", async { while !w.tick().await.lines.iter().any(|l| l[did] == "web") {} }).await;
        w.tick().await;
        assert!(!line_dirs(&w).iter().any(|(_, _, c)| *c == dead), "{kind}: {:?}", line_dirs(&w));
        assert_eq!(w.finding("failing:web").await, None, "{kind}");
    }
}

/// The backend removes whatever is at the path when it gets there. An idle run has
/// set its work dir aside, and the daemon wants the same path before that removal ends.
#[tokio::test]
async fn a_work_dir_waits_for_the_backend_to_forget_its_path_before_reusing_it() {
    let w = World::new();
    declares(&w, &w.dir.join("long"), "[idle]\nsteps = [\"test -f README\"]\nevery = 60\n").await;
    let (starts, release) = backend_held(&w, BackendCall::Remove, "idle-web");
    assert_eq!(w.tick().await.idle[0]["started"], true);
    bounded("the first job ending", w.app.beside_ended()).await;
    assert_eq!(w.tick_alone().await.idle[0]["green"], true);
    let at = PathBuf::from(starts.recv_timeout(STUCK).unwrap());
    assert!(!at.exists());
    // Git can already accept a new tree there while the backend still means to remove it.
    w.git(&w.dir.join("repos/web"), &["worktree", "prune"]).unwrap();
    w.advance(2);
    w.host.ran.lock().unwrap().clear();
    let due = w.tick_alone().await;
    assert!(due.idle.is_empty() && due.failed.is_empty(), "{:?} {:?}", due.idle, due.failed);
    assert!(!w.host.ran.lock().unwrap().iter().any(|s| s.contains("worktree create")));
    release.send(()).unwrap();
    bounded("the backend forgetting the old tree", w.app.beside_ended()).await;
    w.host.programs.backend.off(BackendCall::Remove);
    let next = w.tick().await;
    assert!(next.idle.iter().any(|v| v["started"] == true), "{next:?}");
    assert!(at.join(".git").is_file() && at.join("README").is_file());
    bounded("the new job ending", w.app.beside_ended()).await;
    assert_eq!(w.tick_alone().await.idle[0]["green"], true);
}

/// Seen 2026-12-11: deleting a Swift gate's `.build` (25k files) as a landing's work dir ended
/// held a tick 58 s. Its end in the tick only sets it aside; its removal through the backend and its
/// delete run beside the ticks, and the ticks go on while they take.
#[tokio::test]
async fn a_landing_s_work_dir_slow_to_remove_is_removed_beside_the_ticks_which_go_on() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    let (starts, release) = backend_held(&w, BackendCall::Remove, "landing-web");
    one_done(&w).await;
    w.gated().await;
    let at = line_dirs(&w).into_iter().map(|(p, ..)| p).next().expect("its work dir");
    // Each tick ends however long the removal takes: the finish, then the push, then it lands.
    let landed = w.until_landed().await;
    assert!(landed.landed.iter().any(|l| l["landed"] == "web#1"), "{:?}", landed.landed);
    starts.try_recv().expect("its removal through the backend runs");
    assert!(!at.exists(), "its path is free at once");
    let aside = trash(&w);
    assert_eq!(aside.len(), 1, "its files wait in the trash: {aside:?}");
    // Every removal from now on ends at once: a promotion's work dir may follow it.
    w.host.programs.backend.off(BackendCall::Remove);
    release.send(()).unwrap();
    bounded("its removal ending", w.app.beside_ended()).await;
    let t = w.tick_alone().await;
    assert!(!t.work_dirs.iter().any(|d| d["error"].is_string()), "nothing failed: {:?}", t.work_dirs);
    assert!(!aside[0].exists(), "its files are deleted");
    assert!(!line_dirs(&w).iter().any(|(p, ..)| *p == at), "the backend forgot it");
    // Git deletes `.git/worktrees` with its last worktree, and a list then fails: no removal may still run.
    bounded("what the tick left beside it ending", w.app.beside_ended()).await;
    let repo = w.dir.join("repos").join("web");
    let registered = w.git(&repo, &["worktree", "list", "--porcelain"]).unwrap();
    assert!(!registered.contains("landing-web"), "git forgot it: {registered}");
}

#[tokio::test]
async fn a_work_dir_whose_delete_fails_is_left_in_the_trash_and_the_sweep_deletes_it() {
    let w = World::new();
    let dir = w.dir.join("long");
    std::fs::create_dir_all(&dir).unwrap();
    // The fast gate leaves a directory nothing may delete from, until the scenario allows it.
    declares(&w, &dir, "[gate]\nfast = \"mkdir -p junk/locked && touch junk/locked/f && chmod 555 junk/locked\"\n")
        .await;
    one_done(&w).await;
    w.gated().await;
    w.until_landed().await;
    // The tick after its delete failed names it, and deletes it again.
    let failed = bounded("its delete failing", async {
        loop {
            bounded("its removal ending", w.app.beside_ended()).await;
            let t = w.tick_alone().await;
            if let Some(f) = t.work_dirs.iter().find(|d| d["error"].is_string()).cloned() {
                return (f, t.work_dirs);
            }
            tokio::time::sleep(crate::fixture::LOOK).await;
        }
    })
    .await;
    let (f, swept) = failed;
    let left = PathBuf::from(f["trash"].as_str().unwrap());
    assert!(left.exists(), "its files stay in the trash: {f}");
    assert!(swept.iter().any(|d| d["trash"] == f["trash"] && d["deleting"] == true), "{swept:?}");
    // The promotion's, due once it landed, may stand.
    assert!(!line_dirs(&w).iter().any(|(_, n, _)| n.starts_with("landing")), "the backend forgot it");
    std::fs::set_permissions(left.join("junk/locked"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    // A sweep after its last failed try hands it to a delete that can.
    bounded("the sweep deleting it", async {
        while left.exists() {
            w.app.beside_ended().await;
            w.tick_alone().await;
            w.app.beside_ended().await;
        }
    })
    .await;
    assert_eq!(trash(&w), Vec::<PathBuf>::new());
}

/// Seen 2026-12-11: removing a landed agent-cli worker's worktree (its `target`, tens of thousands
/// of files) held a tick 67.7 s. A landed worker's worktree is set aside in the tick and removed
/// beside it, its branch forgotten once it is.
#[tokio::test]
async fn a_landed_worker_s_worktree_slow_to_remove_is_removed_beside_the_ticks_which_go_on() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    let (starts, release) = backend_held(&w, BackendCall::Remove, "web-1-1");
    one_done(&w).await;
    let tree = crate::fixture::worktree(&worker(&w.app).await);
    w.gated().await;
    let landed = w.until_landed().await;
    assert!(landed.landed.iter().any(|l| l["landed"] == "web#1"), "{:?}", landed.landed);
    // The tick that landed it ended while its worktree's removal runs.
    starts.recv_timeout(STUCK).expect("its worktree's removal through the backend runs");
    assert!(!tree.exists(), "its path is free at once");
    w.host.programs.backend.off(BackendCall::Remove);
    release.send(()).unwrap();
    bounded("its removal ending", w.app.beside_ended()).await;
    let repo = w.dir.join("repos").join("web");
    let branches = w.git(&repo, &["branch", "--list", "factorium/web-1-1"]).unwrap();
    assert_eq!(branches, "", "its branch is forgotten once it is removed");
    let registered = w.git(&repo, &["worktree", "list", "--porcelain"]).unwrap();
    assert!(!registered.contains("web-1-1"), "git forgot it: {registered}");
    let t = w.tick_alone().await;
    assert!(!t.work_dirs.iter().any(|d| d["error"].is_string()), "nothing failed: {:?}", t.work_dirs);
}

/// Seen 2026-12-12: a landing's end deleted its slot's previous `target` (6.8 GB, 35k files) in
/// place, 117 s of one tick. The tick deletes no cache: the slot's previous copy is renamed into
/// the trash, the work dir's put at the slot, and the old one deleted beside the ticks. Here the
/// old copy holds a dir nothing may delete from, so a delete in the tick would leave it at the slot.
#[tokio::test]
async fn a_slot_s_previous_cache_goes_to_the_trash_and_the_work_dir_s_takes_its_place() {
    let w = World::new();
    let dir = w.dir.join("long");
    declares(&w, &dir, "[gate]\nfast = \"mkdir -p target && touch target/new && {long}\"\n").await;
    one_done(&w).await;
    w.tick_stacked().await;
    until_file(&dir.join("started")).await;
    // While the gate runs, its slot gets a copy again (another job's end).
    let slot = w.data().cache(factorium::LineDir::Landing, "web", 0).join("target");
    let locked = slot.join("locked");
    std::fs::create_dir_all(&locked).unwrap();
    std::fs::write(locked.join("old"), "x").unwrap();
    let mode = |d: &Path, m| std::fs::set_permissions(d, std::os::unix::fs::PermissionsExt::from_mode(m)).unwrap();
    mode(&locked, 0o555);
    std::fs::write(dir.join("release"), "").unwrap();
    w.until_landed().await;
    assert!(slot.join("new").exists() && !locked.exists(), "the work dir's copy is at the slot");
    let old: Vec<_> = trash(&w).into_iter().filter(|t| t.join("locked/old").exists()).collect();
    assert_eq!(old.len(), 1, "the old copy waits whole in the trash: {:?}", trash(&w));
    mode(&old[0].join("locked"), 0o755);
    bounded("the sweep deleting it", async {
        while old[0].exists() {
            w.app.beside_ended().await;
            w.tick_alone().await;
            w.app.beside_ended().await;
        }
    })
    .await;
}

/// Seen 2026-12-24: a tick on a short disk deleted the line's caches itself, 40 s of its 46 s. It
/// only renames each into the trash. Here one holds a dir nothing may delete from, so its delete
/// stays undone while the ticks go on.
#[tokio::test]
async fn a_short_disk_s_caches_go_to_the_trash_and_are_deleted_beside_the_ticks_which_go_on() {
    let w = World::new();
    let cache = w.data().cache(factorium::LineDir::Landing, "web", 0);
    let locked = cache.join("target/locked");
    std::fs::create_dir_all(&locked).unwrap();
    std::fs::write(locked.join("old"), "x").unwrap();
    let mode = |d: &Path, m| std::fs::set_permissions(d, std::os::unix::fs::PermissionsExt::from_mode(m)).unwrap();
    mode(&locked, 0o555);
    w.host.reading.lock().unwrap().disk_free = 19 * GIB;
    let t = w.tick_alone().await;
    assert!(t.steps.iter().any(|s| s.step == "reclaiming build caches"), "{:?}", t.steps);
    for _ in 0..2 {
        assert!(!cache.exists(), "gone from its place");
        w.tick_alone().await;
    }
    let old = trash(&w);
    assert!(old.len() == 1 && old[0].join("target/locked/old").exists(), "it waits whole in the trash: {old:?}");
    mode(&old[0].join("target/locked"), 0o755);
    bounded("the sweep deleting it", async {
        while old[0].exists() {
            w.app.beside_ended().await;
            w.tick_alone().await;
        }
    })
    .await;
}

/// The disk stays short while the deletes run. A running job's caches are in its work dir, none of
/// those reclaimed.
#[tokio::test]
async fn a_disk_short_over_several_ticks_has_each_cache_deleted_once_and_a_running_gate_s_left() {
    let w = World::new();
    let dir = w.dir.join("long");
    declares(&w, &dir, "[gate]\nfast = \"mkdir -p target && touch target/new && {long}\"\n").await;
    one_done(&w).await;
    w.tick_stacked().await;
    until_file(&dir.join("started")).await;
    let caches = [factorium::LineDir::Promotion, factorium::LineDir::Cut].map(|k| w.data().cache(k, "web", 0));
    for c in &caches {
        std::fs::create_dir_all(c.join("target")).unwrap();
    }
    w.host.reading.lock().unwrap().disk_free = 19 * GIB;
    let mut did = Vec::new();
    for _ in 0..3 {
        did.extend(w.tick_alone().await.work_dirs);
    }
    let once = caches.map(|c| json!({ "cache": c, "reclaimed": true }));
    assert_eq!(did, once);
    let gate = line_dirs(&w).into_iter().find(|(_, n, _)| n.starts_with("landing web")).unwrap().0;
    assert!(gate.join("target/new").exists(), "the running gate keeps its cache");
    std::fs::write(dir.join("release"), "").unwrap();
    w.until_landed().await;
}

/// `web`, its gate asking for `docker`, which is down (its probe fails while `docker/up` is
/// missing), once someone pushed to its base by hand: the promotion merges the moved base in
/// its work dir and its gate waits for docker. Answers docker's dir.
async fn moved_base_waits_for_docker(w: &World) -> PathBuf {
    let docker = w.dir.join("docker");
    std::fs::create_dir_all(&docker).unwrap();
    let probe = format!("test -e {}/up || {{ echo 'Cannot connect to the Docker daemon'; exit 1; }}", docker.display());
    let resource = factorium_domain::settings::Resource { slots: 4, probe: Some(probe), ..Default::default() };
    w.app.resource_declare("docker", Some(resource), false).await.unwrap();
    w.app.settings_set(Some("down_bound"), Some(1_000_000)).await.unwrap();
    w.checkout("web").await;
    w.kit().await;
    w.land_by_hand("web", "factorium.toml", "[gate]\nfast = \"true\"\nresources = [\"docker\"]\n");
    w.push_by_hand("web", "main", "hotfix", "x");
    docker
}

/// The promotion's work dirs of `web` now: path and HEAD.
fn promotion_dirs(w: &World) -> Vec<(PathBuf, String)> {
    let dirs = line_dirs(w).into_iter().filter(|(_, n, _)| n.starts_with("promotion web"));
    dirs.map(|(p, ..)| {
        let head = w.git(&p, &["rev-parse", "HEAD"]).unwrap();
        (p, head)
    })
    .collect()
}

/// The work-dir findings doctor answers now.
async fn work_dir_findings(w: &World) -> Vec<Value> {
    w.findings().await.into_iter().filter(|f| f["key"].as_str().unwrap().starts_with("work_dir:")).collect()
}

/// Ticks as the daemon does, a minute apart, `n` of them: some find a fetch of `web` just
/// started, and leave it be that tick.
async fn ticks_a_minute_apart(w: &World, n: usize) -> Vec<Value> {
    let mut swept = Vec::new();
    for _ in 0..n {
        w.advance(1);
        swept.extend(w.tick_alone().await.work_dirs);
        w.app.beside_ended().await;
    }
    swept
}

/// The proving tip stays put while the base advances twice. The second merge must
/// start at proving again or it would publish the first, ungated merge too.
#[tokio::test]
async fn a_promotion_waiting_for_its_gate_merges_a_second_push_onto_proving() {
    let w = World::new();
    moved_base_waits_for_docker(&w).await;
    let proving = w.remote_tip("web", "proving");
    let parents = || {
        let dirs = promotion_dirs(&w);
        let [(dir, _)] = dirs.as_slice() else { panic!("one promotion: {dirs:?}") };
        w.git(dir, &["log", "-1", "--format=%P"]).unwrap()
    };
    ticks_a_minute_apart(&w, 2).await;
    assert_eq!(parents(), format!("{proving} {}", w.remote_tip("web", "main")));

    let first = parents();
    w.push_by_hand("web", "main", "hotfix", "second");
    bounded("the second push merged", async {
        while parents() == first {
            ticks_a_minute_apart(&w, 1).await;
        }
    })
    .await;
    assert_eq!(parents(), format!("{proving} {}", w.remote_tip("web", "main")));
}

/// Seen 2026-12-17 on asics-qortex-internal-history (daemon.log, 15:39-15:45 JST): a promotion that merged a base moved outside factorium and
/// waited for its gate's resource lost its work dir to the sweep at the tick its checkout's fetch
/// started (the checkout not judged, its work dir not asked for), kept for the merge it held; the
/// next tick could make none at that path. It keeps its one work dir, the same merge in it,
/// until docker is up, then gates and promotes.
#[tokio::test]
async fn a_promotion_merging_a_moved_base_keeps_its_work_dir_while_its_resource_is_down_then_promotes() {
    let w = World::new();
    let docker = moved_base_waits_for_docker(&w).await;
    let moved = w.remote_tip("web", "main");
    let proving = w.remote_tip("web", "proving");
    let swept = ticks_a_minute_apart(&w, 2).await;
    let first = promotion_dirs(&w);
    assert_eq!(first.len(), 1, "its work dir: {:?} {swept:?}", line_dirs(&w));
    let parents = w.git(&first[0].0, &["log", "-1", "--format=%P"]).unwrap();
    assert_eq!(parents, format!("{proving} {moved}"), "the merge of the moved base onto proving");
    let swept = ticks_a_minute_apart(&w, 6).await;
    assert_eq!(promotion_dirs(&w), first, "one work dir, the same merge in it: {swept:?}");
    assert!(!swept.iter().any(|d| d["work_dir"].as_str().is_some_and(|n| n.starts_with("promotion"))), "{swept:?}");
    assert_eq!(work_dir_findings(&w).await, Vec::<Value>::new(), "{swept:?}");
    let failed = w.findings().await.into_iter().filter(|f| f["key"].as_str().unwrap().starts_with("failing:"));
    assert_eq!(failed.collect::<Vec<_>>(), Vec::<Value>::new());
    std::fs::write(docker.join("up"), "").unwrap();
    bounded("its promotion", async {
        while w.remote_tip("web", "main") == moved {
            ticks_a_minute_apart(&w, 1).await;
        }
    })
    .await;
    let promoted = w.remote_tip("web", "main");
    assert_eq!((promoted.as_str(), w.remote_tip("web", "proving")), (first[0].1.as_str(), promoted.clone()));
    ticks_a_minute_apart(&w, 1).await;
    assert_eq!(promotion_dirs(&w), Vec::new(), "removed once it promoted");
}

/// That promotion given up (proving moved by hand on top of the merge of the
/// base, so the tip it waited to gate is no longer due): its work dir goes when
/// the merge it holds is factorium's own; one holding a commit of another's on
/// top of it, a person's merge of two commits found elsewhere, or one named as
/// a merge of a moved base whose parent is a commit of their own is kept, and
/// doctor names that commit alone.
#[tokio::test]
async fn a_promotion_merging_a_moved_base_given_up_leaves_no_work_dir_and_one_holding_anothers_commit_is_kept() {
    let w = World::new();
    moved_base_waits_for_docker(&w).await;
    let cases = ["factorium_merge", "anothers_commit", "merge_by_hand", "forged_name"];
    for (i, case) in cases.into_iter().enumerate() {
        if i > 0 {
            let by_hand = w.dir.join("by-hand");
            w.git(&by_hand, &["push", "-q", "origin", "proving:main"]).unwrap();
            w.push_by_hand("web", "main", &format!("hotfix-{i}"), "x");
        }
        let (proving, moved) = (w.remote_tip("web", "proving"), w.remote_tip("web", "main"));
        bounded(case, async {
            while promotion_dirs(&w).is_empty() {
                ticks_a_minute_apart(&w, 1).await;
            }
        })
        .await;
        let dirs = promotion_dirs(&w);
        assert_eq!(dirs.len(), 1, "{case}: {:?}", line_dirs(&w));
        let held = &dirs[0].0;
        let expected: Option<&str> = match case {
            "factorium_merge" => None,
            "anothers_commit" => {
                w.commit(held, "mine", "a person's");
                Some("write mine")
            }
            "merge_by_hand" | "forged_name" => {
                let (subject, parents) = if case == "forged_name" {
                    w.commit(held, "mine", "a person's");
                    ("Merge main (moved outside factorium, 0000000) into proving", ["HEAD", proving.as_str()])
                } else {
                    ("Merge by hand", [proving.as_str(), moved.as_str()])
                };
                let merge = w
                    .git(held, &["commit-tree", "HEAD^{tree}", "-p", parents[0], "-p", parents[1], "-m", subject])
                    .unwrap();
                w.git(held, &["reset", "-q", "--hard", &merge]).unwrap();
                Some(subject)
            }
            _ => unreachable!(),
        };
        // A fast-forward to the base ends the promotion. With another change on
        // top a new promotion is due, but it must leave the person's commit alone.
        let by_hand = w.dir.join("by-hand");
        w.git(&by_hand, &["checkout", "-q", "-B", "proving", "origin/proving"]).unwrap();
        w.git(&by_hand, &["merge", "-q", "--no-edit", "origin/main"]).unwrap();
        if case == "anothers_commit" {
            w.commit(&by_hand, "new", "on top");
        }
        w.git(&by_hand, &["push", "-q", "origin", "proving"]).unwrap();
        // Every other tick only fetches. One judged starts on the new promotion's work dir, whose
        // path this one holds; the sweep takes this one at the next judged, once that failed.
        let swept = ticks_a_minute_apart(&w, 6).await;
        let found = work_dir_findings(&w).await;
        if let Some(needle) = expected {
            assert!(held.exists(), "{case}: kept: {swept:?}");
            assert_eq!(found.len(), 1, "{case}: {found:?}");
            let what = found[0]["what"].as_str().unwrap();
            assert!(what.contains(needle), "{case}: expected {needle:?} in {what}");
            if case == "anothers_commit" {
                assert!(!what.contains("moved outside factorium"), "{case}: {what}");
            }
            Backend::new(&*w.host, DEFAULT_BACKEND).remove(held, factorium_host::Changes::Discard).unwrap();
            w.git(&w.dir.join("repos/web"), &["worktree", "prune"]).unwrap();
        } else {
            assert!(!held.exists(), "{case}: removed: {swept:?}");
            assert_eq!(found, Vec::<Value>::new(), "{case}");
        }
    }
}
