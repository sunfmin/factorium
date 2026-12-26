//! Promotion and cut: when they run, and what a red one leaves.

use factorium_host::fork::Alone as _;
use serde_json::json;

use factorium::host::{Clock, Host, Proc};
use factorium_domain::line::{self, Bounds, Due, Line, LineEvent, Look, Move, NoCut, NotDue};

use crate::fixture::{CLAUDE, NEEDS_NEWER, World, findings, id, proved, worker, worktree};

#[tokio::test]
async fn a_red_slow_gate_holds_the_base_and_is_a_finding_until_a_new_tip() {
    let w = World::new();
    w.working(CLAUDE, "a").await;
    let main = w.remote_tip("web", "main");
    let wk = worker(&w.app).await;
    w.done(&wk, "SLOWRED", "x").await;
    let t = w.tick().await;
    assert_eq!(t.landed[0]["landed"], "web#1", "the fast gate is green");
    assert!(t.lines.iter().any(|l| l["promotion"] == "web" && l["red"].is_string()), "{:?}", t.lines);
    assert_eq!(w.remote_tip("web", "main"), main);
    let doctor = w.app.doctor().await.unwrap();
    assert!(findings(&doctor)[0]["what"].as_str().unwrap().contains("slow gate is red"));
    w.advance(61);
    assert!(w.tick().await.lines.is_empty(), "the same tip is not gated again");
    assert_eq!(w.remote_tip("web", "main"), main, "nor promoted while it is the red one");
    let again = w.app.promote("web").await.unwrap();
    assert!(again["red"].is_string(), "by hand it is gated again: {again}");

    // A new tip, the red fixed: promoted.
    w.app.issue_add("web", "b", "body", false, &[]).await.unwrap();
    w.tick().await;
    let wk = worker(&w.app).await;
    let tree = worktree(&wk);
    w.git(&tree, &["rm", "-q", "SLOWRED"]).unwrap();
    w.git(&tree, &["commit", "-q", "-m", "green"]).unwrap();
    w.app.worker_done(id(&wk), None).await.unwrap();
    let t = w.tick().await;
    assert!(t.lines.iter().any(|l| l["promoted"] == "web"), "{:?}", t.lines);
}

/// Seen 2026-11-22 (factorium#202): a red slow gate's finding carried only
/// its tail, and what named the failing seed was above it.
#[tokio::test]
async fn a_red_slow_gate_names_the_file_that_keeps_its_whole_output_and_old_ones_go() {
    let w = World::new();
    w.working(CLAUDE, "a").await;
    let outputs = w.data().gate_outputs("web");
    std::fs::create_dir_all(&outputs).unwrap();
    let old: Vec<_> = (0..25).map(|n| outputs.join(format!("{n:013}-slow-old.log"))).collect();
    for o in &old {
        std::fs::write(o, "old\n").unwrap();
    }
    let toml = "[gate]\nfast = \"true\"\nslow = \"echo the first line; seq 2 200; exit 1\"\n";
    w.done(&worker(&w.app).await, "factorium.toml", toml).await;
    let t = w.tick().await;
    let red = t.lines.iter().find(|l| l["promotion"] == "web").expect("a promotion ran")["red"].clone();
    let red = red.as_str().unwrap();
    assert!(!red.contains("the first line"), "past the tail: {red}");
    let doctor = w.app.doctor().await.unwrap();
    let what = findings(&doctor)[0]["what"].as_str().unwrap().to_string();
    let path = what.rsplit_once("whole output: ").expect("names the file").1.trim();
    let whole = std::fs::read_to_string(path).unwrap();
    assert!(whole.starts_with("the first line\n2\n") && whole.ends_with("200\n"), "{whole}");
    let left = std::fs::read_dir(&outputs).unwrap().count();
    assert_eq!(left, 20, "the newest 20 are kept");
    // The landing's fast gate and the promotion's slow gate are the newest two.
    assert!(!old[6].exists() && old[7].exists(), "the oldest go first");
}

/// Gates that write which of them ran, and on what, to `ran` in the world's
/// directory: the fast gate `fast`, the slow steps `slow` (`same`: the fast gate's command).
fn logging(w: &World, same: bool) -> (String, std::path::PathBuf) {
    let log = w.dir.join("ran");
    let say = |what: &str| format!("echo {what} >> {}", log.display());
    let slow = if same { say("fast") } else { say("slow") };
    (format!("[gate]\nfast = \"{}\"\nslow = \"{slow}\"\n", say("fast")), log)
}

fn ran(log: &std::path::Path) -> String {
    std::fs::read_to_string(log).unwrap_or_default()
}

/// Each landing fast-gates the commit it pushes:
/// a tip a green landing pushed is promoted on the slow steps alone. A
/// `slow` that is the fast gate's command holds nothing the fast gate lacks:
/// such a tip is promoted with no gate at all.
#[tokio::test]
async fn a_promotion_of_a_tip_a_green_landing_pushed_runs_only_the_slow_steps_or_none_if_they_are_the_fast_gate() {
    let w = World::new();
    w.working(CLAUDE, "a").await;
    let (toml, log) = logging(&w, false);
    w.done(&worker(&w.app).await, "factorium.toml", &toml).await;
    let t = w.tick().await;
    let commit = t.landed[0]["commit"].clone();
    let promoted = t.lines.iter().find(|l| l["promoted"] == "web").expect("promoted");
    assert_eq!(ran(&log), "fast\nslow\n", "the landing's fast gate, then the slow steps alone");
    assert_eq!(promoted["gated"], "slow steps only, tip gated green by web#1's landing");
    assert_eq!(json!(w.remote_tip("web", "main")), commit, "then the fast-forward");
    let doctor = w.app.doctor().await.unwrap();
    let seen = json!([{ "checkout": "web", "tip": commit, "gated": promoted["gated"] }]);
    assert_eq!(doctor["promoted"], seen, "doctor says which case ran");

    // #2 lands a `slow` that is the fast gate's command.
    let (toml, _) = logging(&w, true);
    w.app.issue_add("web", "b", "body", false, &[]).await.unwrap();
    w.tick().await;
    w.done(&worker(&w.app).await, "factorium.toml", &toml).await;
    let t = w.tick().await;
    assert!(t.lines.iter().any(|l| l["promoted"] == "web"), "{:?}", t.lines);
    assert_eq!(ran(&log), "fast\nslow\nfast\n", "#2's landing's gate alone");
    assert_eq!(json!(w.remote_tip("web", "main")), t.landed[0]["commit"]);
}

/// The shortcut is taken only on evidence: a tip no green landing pushed
/// (here, one pushed by hand) runs the fast gate, then the slow steps.
#[tokio::test]
async fn a_promotion_of_a_tip_no_green_landing_pushed_runs_the_fast_gate_then_the_slow_steps() {
    let w = World::new();
    w.two_at_work().await;
    let (toml, log) = logging(&w, false);
    w.land_by_hand("web", "factorium.toml", &toml);
    // #2 works on: #1's landing is not promoted on its own tick.
    w.lands("web", 1, "a").await;
    assert_eq!(ran(&log), "fast\n");
    w.push_by_hand("web", "proving", "by-hand", "x");
    let tip = w.remote_tip("web", "proving");
    let promoted = w.app.promote("web").await.unwrap();
    assert_eq!(promoted["gated"], "fast gate and slow steps", "{promoted}");
    assert_eq!(ran(&log), "fast\nfast\nslow\n");
    assert_eq!(w.remote_tip("web", "main"), tip);
}

#[tokio::test]
async fn promote_and_cut_by_hand_run_now_and_factorium_commits_as_the_hosts_identity_or_its_own() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    let author = |sha: &str| w.git(&w.dir.join("remotes/web.git"), &["log", "-1", "--format=%an <%ae>", sha]).unwrap();
    assert_eq!(w.app.promote("web").await.unwrap()["promoted"], json!(null));
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    w.app.issue_add("web", "b", "body", false, &[]).await.unwrap();
    w.tick().await;
    w.tick().await;
    let landed = w.lands("web", 1, "a").await.commit;
    assert_eq!(author(&landed), "factorium <factorium@localhost>", "a fresh host has no identity");
    assert_eq!(w.app.promote("web").await.unwrap()["tip"], landed.as_str());
    assert_eq!(w.app.cut("web").await.unwrap()["version"], "v0.1.0");
    let mut config = std::fs::OpenOptions::new().append(true).open(w.host.home().join(".gitconfig")).unwrap();
    std::io::Write::write_all(&mut config, b"[user]\n\tname = Ann\n\temail = ann@host\n").unwrap();
    // Idle once #2 lands: that tick promotes and cuts by itself.
    let landed = w.lands("web", 2, "b").await.commit;
    assert_eq!(author(&landed), "Ann <ann@host>", "the host's config is its home's");
    assert!(w.git(&w.dir.join("remotes/web.git"), &["rev-parse", "v0.1.1"]).is_ok());
    assert_eq!(w.app.cut("web").await.unwrap()["cut"], json!(null), "nothing new to cut");
    let version = w.git(&w.dir.join("remotes/web.git"), &["show", "v0.1.1:VERSION"]);
    assert!(version.is_err(), "a step's own changes stay its own: the tag is on what it committed");
}

#[tokio::test]
async fn a_failed_cut_is_a_finding_and_waits_for_a_new_promotion() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    // The repo now declares a cut whose step fails.
    let toml = "[gate]\nfast = \"true\"\n\n[cut]\nsteps = [\"true\", \"exit 7\"]\n";
    w.land_by_hand("web", "factorium.toml", toml);
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    w.tick().await;
    let t = {
        let wk = worker(&w.app).await;
        w.done(&wk, "a", "x").await;
        w.tick().await
    };
    let failed = t.lines.iter().find(|l| l["cut"] == "web").expect("a cut ran");
    assert!(failed["failed"].as_str().unwrap().contains("exit 7"));
    assert!(failed["retries_at"].is_string(), "a step failed: it tries once more: {failed}");
    assert!(w.findings().await.is_empty(), "no finding before its retry: {:?}", w.findings().await);
    assert!(w.tick().await.lines.is_empty(), "not tried again on every tick");
    // Its retry, `cut_retry` later, fails too: now it is a finding naming both tries.
    w.advance(15);
    let t = w.tick().await;
    let again = t.lines.iter().find(|l| l["cut"] == "web").expect("its retry ran");
    assert_eq!((&again["version"], &again["retries_at"]), (&json!("v0.1.0"), &json!(null)), "{again}");
    assert!(again["retried"].as_str().unwrap().contains("exit 7"), "{again}");
    let finding = w.findings().await[0]["what"].as_str().unwrap().to_string();
    assert!(finding.contains("cutting v0.1.0 failed twice: first: "), "{finding}");
    assert_eq!(finding.matches("exit 7").count(), 2, "it names both tries: {finding}");
    w.advance(15);
    assert!(w.tick().await.lines.is_empty(), "tried once more only");
    assert!(w.host.brewed().is_empty());
    let remote = w.dir.join("remotes/web.git");
    assert!(w.git(&remote, &["rev-parse", "v0.1.0"]).is_err(), "no tag before its steps pass");
    // The fix lands and is promoted: the settled line cuts again by itself (factorium#251).
    w.land_by_hand("web", "factorium.toml", "[gate]\nfast = \"true\"\n\n[cut]\nsteps = [\"true\"]\n");
    w.app.issue_add("web", "b", "body", false, &[]).await.unwrap();
    w.tick().await;
    let t = {
        let wk = worker(&w.app).await;
        w.done(&wk, "b", "y").await;
        w.tick().await
    };
    let cut = t.lines.iter().find(|l| l["cut"] == "web").expect("cut again after the promotion");
    assert_eq!((cut["version"].as_str(), cut["failed"].as_str()), (Some("v0.1.0"), None), "{cut}");
    assert!(w.findings().await.is_empty(), "{:?}", w.findings().await);
}

#[tokio::test]
async fn a_cut_whose_steps_leave_head_unreadable_records_its_failure_and_tags_nothing() {
    let w = World::new();
    w.checkout("web").await;
    let remote = w.dir.join("remotes/web.git");
    // A passing step leaves HEAD unborn: the cut fails as tagging failed, with no tag pushed.
    w.push_by_hand(
        "web",
        "proving",
        "factorium.toml",
        "[gate]\nfast = \"true\"\n\n[cut]\nsteps = [\"git checkout -q --orphan empty\"]\n",
    );
    w.app.promote("web").await.unwrap();
    let cut = w.app.cut("web").await.unwrap();
    let failed = cut["failed"].as_str().unwrap_or_else(|| panic!("recorded failed: {cut}"));
    assert!(failed.starts_with("tagging failed: "), "{cut}");
    assert!(w.git(&remote, &["rev-parse", "v0.1.0"]).is_err(), "nothing tagged");

    // A failing step that also leaves HEAD unborn keeps the step's own error, not tagging failed.
    w.push_by_hand(
        "web",
        "proving",
        "factorium.toml",
        "[gate]\nfast = \"true\"\n\n[cut]\nsteps = [\"git checkout -q --orphan empty && exit 7\"]\n",
    );
    w.app.promote("web").await.unwrap();
    let cut = w.app.cut("web").await.unwrap();
    let failed = cut["failed"].as_str().unwrap_or_else(|| panic!("recorded failed: {cut}"));
    assert!(failed.contains("exit 7") && !failed.contains("tagging failed"), "{cut}");
    assert!(w.git(&remote, &["rev-parse", "v0.1.0"]).is_err(), "nothing tagged");
}

/// Seen 2026-12-01: GitHub gave the tap's release job no macOS runner, and
/// the cut's step failed; a cut by hand minutes later went through. A cut
/// that failed in a step tries once more `cut_retry` later, under the queue
/// as any cut, and is no finding unless that fails too.
#[tokio::test]
async fn a_cut_whose_step_fails_once_is_tried_again_and_installed_with_no_finding() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    let once = w.dir.join("once");
    let step = format!("test -e {0} || {{ touch {0}; exit 7; }}", once.display());
    let toml = format!("[gate]\nfast = \"true\"\n\n[cut]\nsteps = [{step:?}]\nformula = \"web\"\n");
    w.land_by_hand("web", "factorium.toml", &toml);
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    w.tick().await;
    let t = {
        let wk = worker(&w.app).await;
        w.done(&wk, "a", "x").await;
        w.tick().await
    };
    let failed = t.lines.iter().find(|l| l["cut"] == "web").expect("a cut ran");
    assert!(failed["failed"].as_str().unwrap().contains("exit 7"), "{failed}");
    let at = failed["retries_at"].as_str().expect("it names when it tries again").to_string();
    let doctor = w.app.doctor().await.unwrap().to_string();
    assert!(!doctor.contains("cutting v0.1.0 failed"), "no finding while its retry is owed: {doctor}");
    w.advance(14);
    assert!(!w.tick().await.lines.iter().any(|l| l["cut"] == "web"), "not before its wait passed");
    w.advance(1);
    let t = w.tick().await;
    let cut = t.lines.iter().find(|l| l["cut"] == "web").unwrap_or_else(|| panic!("its retry at {at}: {:?}", t.lines));
    assert_eq!((&cut["version"], &cut["failed"], &cut["installed"]), (&json!("v0.1.0"), &json!(null), &json!("web")));
    assert!(cut["retried"].as_str().unwrap().contains("exit 7"), "the record names the retry: {cut}");
    assert_eq!(w.host.programs.brew.lock().unwrap().installed["web"], "0.1.0");
    let doctor = w.app.doctor().await.unwrap().to_string();
    assert!(!doctor.contains("cutting v0.1.0 failed"), "no finding: {doctor}");
}

/// Seen 2026-12-15 on wxread: another cut's dispatch of v0.1.50 cancelled the tap run of this
/// host's v0.1.49, whose step failed. A failed cut whose base a newer version is tagged on,
/// or past, is read back as that version, installed: no retry, no new cut, no finding.
#[tokio::test]
async fn a_cut_failed_in_a_step_that_a_newer_cut_tagged_past_is_read_back_as_that_one() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    let toml = "[gate]\nfast = \"true\"\n\n[cut]\nsteps = [\"exit 7\"]\nformula = \"web\"\n";
    w.land_by_hand("web", "factorium.toml", toml);
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    w.tick().await;
    let t = {
        let wk = worker(&w.app).await;
        w.done(&wk, "a", "x").await;
        w.tick().await
    };
    let failed = t.lines.iter().find(|l| l["cut"] == "web").expect("a cut ran");
    assert_eq!((&failed["version"], failed["failed"].is_string()), (&json!("v0.1.0"), true), "{failed}");
    // The other cut tags v0.1.1 on the base, and Homebrew installs it.
    w.git(&w.dir.join("remotes/web.git"), &["tag", "v0.1.1", "main"]).unwrap();
    w.host.programs.brew.lock().unwrap().installed.insert("web".into(), "0.1.1".into());
    let t = w.tick().await;
    let read = t.lines.iter().find(|l| l["cut"] == "web").unwrap_or_else(|| panic!("read back: {:?}", t.lines));
    assert_eq!((&read["version"], &read["in_place_of"]), (&json!("v0.1.1"), &json!("v0.1.0")), "{read}");
    w.advance(15);
    assert!(!w.tick().await.lines.iter().any(|l| l["cut"] == "web"), "no retry: the line is cut");
    assert!(w.findings().await.is_empty(), "{:?}", w.findings().await);
}

/// Seen 2026-11-26: a cut that ended after its version commit left that
/// version's tag behind, fetched while origin held it; the next cut numbered
/// past it, and its tag would not apply. Each cut numbers from origin's tags
/// alone, and its commit and tag name the same version.
#[tokio::test]
async fn a_cut_that_ended_after_its_version_commit_and_tag_leaves_the_next_one_its_number() {
    let w = World::new();
    let checkout = w.checkout("web").await;
    w.kit().await;
    // Its own identity: a runner (GitHub's) has no git user of its own.
    let commit = r#"'echo $FACTORIUM_VERSION > VERSION && git add VERSION && git -c user.name=f -c user.email=f@f commit -qm "cut $FACTORIUM_VERSION"'"#;
    // As release.sh does: the tag pushed, the checkout fetching it then, the tag taken back.
    let ends = format!(
        "'git push -q origin HEAD:refs/tags/$FACTORIUM_VERSION && git -C {} fetch -q --tags origin \
         && git push -q origin :refs/tags/$FACTORIUM_VERSION && git tag $FACTORIUM_VERSION && exit 1'",
        checkout.display()
    );
    let toml = |steps: &str| format!("[gate]\nfast = \"true\"\n\n[cut]\nsteps = [{steps}]\n");
    w.land_by_hand("web", "factorium.toml", &toml(&format!("{commit}, {ends}")));
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    w.tick().await;
    let t = {
        let wk = worker(&w.app).await;
        w.done(&wk, "a", "x").await;
        w.tick().await
    };
    let failed = t.lines.iter().find(|l| l["cut"] == "web").expect("a cut ran");
    assert_eq!(failed["version"], "v0.1.0", "{failed}");
    assert!(failed["failed"].is_string(), "{failed}");
    assert!(w.git(&checkout, &["rev-parse", "v0.1.0"]).is_ok(), "the checkout kept the tag origin no longer has");
    // The fix lands and is promoted: the next cut is v0.1.0 again, in its commit and its tag.
    w.land_by_hand("web", "factorium.toml", &toml(commit));
    w.app.issue_add("web", "b", "body", false, &[]).await.unwrap();
    w.tick().await;
    let t = {
        let wk = worker(&w.app).await;
        w.done(&wk, "b", "y").await;
        w.tick().await
    };
    let cut = t.lines.iter().find(|l| l["cut"] == "web").expect("cut again after the promotion");
    assert_eq!((cut["version"].as_str(), cut["failed"].as_str()), (Some("v0.1.0"), None), "{cut}");
    let remote = w.dir.join("remotes/web.git");
    assert_eq!(w.git(&remote, &["log", "-1", "--format=%s", "v0.1.0"]).unwrap(), "cut v0.1.0");
    assert_eq!(w.git(&remote, &["rev-parse", "v0.1.0^{commit}"]).unwrap(), cut["commit"].as_str().unwrap());
}

/// Lands, promotes and cuts one change of `web`, whose cut installs the
/// formula `web`; answers the tick.
async fn cut_one(w: &World) -> factorium::Tick {
    let wk = w.working(CLAUDE, "a").await;
    w.done(&wk, "a", "x").await;
    w.tick().await
}

#[tokio::test]
async fn a_cut_of_the_daemons_own_formula_asks_for_a_restart() {
    let w = World::new();
    let bin = w.running_as(&w.app, "web");
    let t = cut_one(&w).await;
    assert!(t.lines.iter().any(|l| l["cut"] == "web" && l["installed"] == "web"), "{:?}", t.lines);
    assert_eq!(t.restart.as_deref(), Some(&*bin.to_string_lossy()));
    // The new binary was proven on a copy of the database, not the live one, gone once proven.
    let proved = proved(&w, "web", "0.1.0");
    assert_eq!(proved.len(), 1, "once, the cut's proof the swap takes: {proved:?}");
    assert!(proved[0] != w.db && proved[0].starts_with(w.data().root()), "{proved:?}");
    assert!(!proved[0].exists(), "a proven copy is not kept");
    // The keg before is kept until the daemon swapped and its new binary ticked well.
    let old = w.dir.join("brew/Cellar/web/0.0.9");
    assert!(old.exists(), "kept for a link back");
    let swapped = w.run();
    swapped.runs_as(&w.dir.join("brew/Cellar/web/0.1.0/bin/factorium").canonicalize().unwrap());
    swapped.tick().await.unwrap();
    assert!(!old.exists(), "removed once the swap is proven");
    assert!(w.dir.join("brew/Cellar/web/0.1.0").exists());
    let w = World::new();
    w.running_as(&w.app, "other");
    let t = cut_one(&w).await;
    assert!(t.lines.iter().any(|l| l["cut"] == "web" && l["installed"] == "web"), "{:?}", t.lines);
    assert_eq!(t.restart, None, "another formula's cut leaves the daemon as it is");
}

#[tokio::test]
async fn a_cut_from_the_cli_restarts_the_daemon_onto_the_new_binary() {
    let w = World::new();
    let bin = w.running_as(&w.app, "web");
    w.checkout("web").await;
    w.kit().await;
    // Landed, and uncut while the checkout is busy: the daemon does not cut.
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    w.tick().await;
    let wk = worker(&w.app).await;
    w.app.issue_add("web", "b", "body", false, &[]).await.unwrap();
    assert!(w.tick().await.started.is_some(), "b works on");
    w.done(&wk, "a", "x").await;
    let t = w.tick().await;
    assert!(!t.landed.is_empty(), "{t:?}");
    assert!(!t.lines.iter().any(|l| l["cut"] == "web"), "{:?}", t.lines);
    assert_eq!(t.restart, None);
    // The owner, or the watch, cuts by hand in another process.
    w.run().promote("web").await.unwrap();
    let cut = w.run().cut("web").await.unwrap();
    assert_eq!(cut["installed"], "web", "{cut}");
    let t = w.tick().await;
    assert_eq!(t.restart.as_deref(), Some(&*bin.to_string_lossy()), "the next tick swaps the binary");
}

/// v0.1.81 counted as installed while PATH's `factorium` still linked the
/// keg before, which Homebrew had removed: every `factorium` on PATH was
/// gone (factorium#244). The cut relinks it once.
#[tokio::test]
async fn a_cut_whose_path_link_is_left_on_a_removed_keg_relinks_it() {
    let w = World::new();
    let bin = w.running_as(&w.app, "web");
    w.host.programs.brew.lock().unwrap().stale_link = true;
    let t = cut_one(&w).await;
    assert!(t.lines.iter().any(|l| l["cut"] == "web" && l["installed"] == "web"), "{:?}", t.lines);
    assert_eq!(w.host.brewed().iter().filter(|b| *b == "link --overwrite web").count(), 1);
    let on_path = w.dir.join("brew/bin/factorium").canonicalize().unwrap();
    assert_eq!(on_path, w.dir.join("brew/Cellar/web/0.1.0/bin/factorium").canonicalize().unwrap());
    assert_eq!(t.restart.as_deref(), Some(&*bin.to_string_lossy()));
}

#[tokio::test]
async fn a_cut_whose_path_link_relinking_does_not_fix_fails_naming_the_link() {
    let w = World::new();
    w.running_as(&w.app, "web");
    {
        let mut brew = w.host.programs.brew.lock().unwrap();
        (brew.stale_link, brew.relink_fails) = (true, true);
    }
    let t = cut_one(&w).await;
    let cut = t.lines.iter().find(|l| l["cut"] == "web").expect("a cut ran");
    let why = cut["failed"].as_str().expect("the cut fails");
    let link = w.dir.join("brew/bin/factorium");
    assert!(why.contains(&format!("`{}` points to `../Cellar/web/0.0.9/bin/factorium`", link.display())), "{why}");
    assert!(why.contains("after `brew link --overwrite web`"), "{why}");
    let finding = w.findings().await[0]["what"].as_str().unwrap().to_string();
    assert!(finding.contains("cutting v0.1.0 failed") && finding.contains("brew/bin/factorium"), "{finding}");
    // Read back, it is not made while the link stays stale.
    let again = w.tick().await;
    assert!(!again.lines.iter().any(|l| l["read_back"] == true), "{:?}", again.lines);
}

/// A version whose store needed a column the host's database lacked: once
/// swapped in, every tick and command failed (factorium#141).
#[tokio::test]
async fn a_cut_whose_binary_cannot_open_the_hosts_database_fails_and_the_old_one_runs_on() {
    let w = World::new();
    w.running_as(&w.app, "web");
    w.next_binary("web", NEEDS_NEWER);
    let t = cut_one(&w).await;
    let cut = t.lines.iter().find(|l| l["cut"] == "web").expect("a cut ran");
    let why = cut["failed"].as_str().expect("the cut fails");
    assert!(why.contains("no such column: handed_back"), "{why}");
    assert_eq!(t.restart, None, "the old binary runs on");
    // It ran on a copy, kept and named for a look.
    let ran_on = proved(&w, "web", "0.1.0");
    assert_eq!(ran_on.len(), 1, "{ran_on:?}");
    let copy = &ran_on[0];
    assert!(copy != &w.db && copy.exists(), "{copy:?}");
    assert_eq!(std::fs::read(copy).unwrap()[..16], *b"SQLite format 3\0");
    let finding = w.findings().await[0]["what"].as_str().unwrap().to_string();
    assert!(finding.contains("cutting v0.1.0 failed") && finding.contains("no such column: handed_back"), "{finding}");
    assert!(finding.contains(&*copy.to_string_lossy()), "it names the copy: {finding}");
    // Homebrew's links are put back on the keg the daemon runs, kept by the install:
    // every `factorium` on PATH reads the store. The refused keg stays.
    let (old, new) = (w.dir.join("brew/Cellar/web/0.0.9"), w.dir.join("brew/Cellar/web/0.1.0"));
    let on = |link: &str| w.dir.join(link).canonicalize().unwrap();
    assert_eq!(on("brew/opt/web"), old.canonicalize().unwrap());
    assert_eq!(on("brew/bin/factorium"), old.join("bin/factorium").canonicalize().unwrap());
    assert!(new.exists(), "the refused keg is kept");
    let refused = w.finding("daemon:refused:0.1.0").await.expect("doctor reports the refusal");
    assert!(refused["fix"].as_str().unwrap().contains("put back to factorium 0.0.9"), "{refused}");
    // Ticks on: the refusal stands while the link names what was put back, and it is not linked again.
    let t = w.tick().await;
    assert_eq!(t.restart, None);
    assert_eq!(on("brew/opt/web"), old.canonicalize().unwrap(), "read back does not relink it");
    assert!(w.finding("daemon:refused:0.1.0").await.is_some());
    // Another process on the old binary (the daemon, restarted) reads how it was proven, and
    // does not swap: one proof per binary on the host (factorium#241).
    let daemon = w.run();
    daemon.runs_as(&w.dir.join("brew/Cellar/web/0.0.9/bin/factorium").canonicalize().unwrap());
    assert_eq!(daemon.tick().await.unwrap().restart, None);
    assert_eq!(daemon.tick().await.unwrap().restart, None);
    assert_eq!(proved(&w, "web", "0.1.0").len(), 1, "not proven again");
}

/// Pass the cut's waits for the tap, checking the backoff in seconds.
async fn cut_after(w: &World, seconds: &[i64]) -> factorium::Tick {
    let waits = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let record = waits.clone();
    w.clock.on_wait(move |clock, until| {
        let ms = until - clock.now();
        record.lock().unwrap().push(ms);
        clock.advance(ms);
    });
    let t = cut_one(w).await;
    assert_eq!(*waits.lock().unwrap(), seconds.iter().map(|s| s * 1000).collect::<Vec<_>>());
    t
}

#[tokio::test]
async fn a_cut_homebrew_does_not_link_fails_and_says_so() {
    let w = World::new();
    // Homebrew's upgrade succeeds yet it stays on the old version.
    w.host.programs.brew.lock().unwrap().installed.insert("web".into(), "0.0.9".into());
    w.host.programs.brew.lock().unwrap().stuck = true;
    let t = cut_after(&w, &[2, 4, 8, 16, 30, 30]).await;
    let cut = t.lines.iter().find(|l| l["cut"] == "web").expect("a cut ran");
    let why = cut["failed"].as_str().expect("the cut fails");
    assert!(why.contains("web 0.0.9") && why.contains("not 0.1.0"), "{why}");
    assert_eq!(cut["installed"], json!(null));
    assert!(why.contains("for 90s"), "it names the bound waited: {why}");
    let upgrades = w.host.brewed().iter().filter(|b| *b == "upgrade web").count();
    assert_eq!(upgrades, 7, "an installed formula is upgraded, with backoff, before it fails");
    let finding = w.findings().await[0]["what"].as_str().unwrap().to_string();
    assert!(finding.contains("cutting v0.1.0 failed") && finding.contains("not 0.1.0"), "{finding}");
    assert_eq!(t.restart, None, "the daemon does not restart onto a version it lacks");
}

#[tokio::test]
async fn a_cut_installs_once_brew_update_sees_its_version() {
    let w = World::new();
    w.host.programs.brew.lock().unwrap().installed.insert("web".into(), "0.0.9".into());
    // The tap is seconds behind: only the 3rd `brew update` sees the new formula.
    w.host.programs.brew.lock().unwrap().behind = 2;
    let t = cut_after(&w, &[2, 4]).await;
    assert!(t.lines.iter().any(|l| l["cut"] == "web" && l["installed"] == "web"), "{:?}", t.lines);
    assert_eq!(w.host.programs.brew.lock().unwrap().installed["web"], "0.1.0");
    assert_eq!(w.host.brewed().iter().filter(|b| b.starts_with("update")).count(), 3);
    assert!(t.lines.iter().all(|l| l["failed"].is_null()), "no CutFailed: {:?}", t.lines);
    let doctor = w.app.doctor().await.unwrap();
    assert!(!doctor.to_string().contains("cutting v0.1.0 failed"), "no CutFailed: {doctor}");
}

/// Another brew held the formula's lock as the cut installed, and freed it
/// seconds later (factorium#173).
#[tokio::test]
async fn a_cut_waits_for_a_homebrew_lock_another_brew_holds() {
    let w = World::new();
    w.host.programs.brew.lock().unwrap().installed.insert("web".into(), "0.0.9".into());
    w.host.programs.brew.lock().unwrap().locked = 1;
    let t = cut_after(&w, &[2]).await;
    assert!(t.lines.iter().any(|l| l["cut"] == "web" && l["installed"] == "web"), "{:?}", t.lines);
    assert_eq!(w.host.programs.brew.lock().unwrap().installed["web"], "0.1.0");
    assert_eq!(w.host.brewed().iter().filter(|b| *b == "upgrade web").count(), 2, "tried again once freed");
    assert!(t.lines.iter().all(|l| l["failed"].is_null()), "no CutFailed: {:?}", t.lines);
}

#[tokio::test]
async fn a_cut_whose_version_the_lock_holder_installs_is_made() {
    let w = World::new();
    w.host.programs.brew.lock().unwrap().installed.insert("web".into(), "0.0.9".into());
    {
        let mut brew = w.host.programs.brew.lock().unwrap();
        (brew.locked, brew.holder_installs) = (1, true);
    }
    let t = cut_after(&w, &[]).await;
    assert!(t.lines.iter().any(|l| l["cut"] == "web" && l["installed"] == "web"), "{:?}", t.lines);
    assert_eq!(w.host.programs.brew.lock().unwrap().installed["web"], "0.1.0");
    assert_eq!(w.host.brewed().iter().filter(|b| *b == "upgrade web").count(), 1, "the holder installed it");
    assert!(t.lines.iter().all(|l| l["failed"].is_null()), "no CutFailed: {:?}", t.lines);
}

/// Seen 2026-12-14 on slimfit: another cut tagged v0.1.201 of slimfit while v0.1.200's ran,
/// and Homebrew installed it first. A cut whose install finds a newer version installed is
/// superseded: recorded made, no failure and no finding.
#[tokio::test]
async fn a_cut_whose_install_finds_a_newer_cut_installed_is_superseded_not_failed() {
    let w = World::new();
    let remote = w.dir.join("remotes/web.git");
    w.installed("web");
    // The superseded keg is still on disk. Its binary must never run against the database.
    crate::fixture::program(&w.dir.join("brew/Cellar/web/0.1.0/bin/factorium"), crate::fixture::OPENS);
    {
        let mut brew = w.host.programs.brew.lock().unwrap();
        // The first `brew update` sees the tap as it was; by the next, another cut tagged v0.1.1.
        brew.behind = 1;
        brew.during = Some(Box::new(move || {
            let tagged =
                std::process::Command::new("git").arg("-C").arg(&remote).args(["tag", "v0.1.1", "main"]).status_alone();
            assert!(tagged.unwrap().success());
        }));
    }
    let t = cut_after(&w, &[2]).await;
    let cut = t.lines.iter().find(|l| l["cut"] == "web").expect("a cut ran");
    assert_eq!(
        (&cut["version"], &cut["failed"], &cut["superseded"]),
        (&json!("v0.1.0"), &json!(null), &json!("v0.1.1"))
    );
    assert_eq!(w.host.programs.brew.lock().unwrap().installed["web"], "0.1.1");
    assert!(proved(&w, "web", "0.1.0").is_empty(), "the superseded binary was run");
    assert!(w.findings().await.is_empty(), "{:?}", w.findings().await);
}

/// Its tag pushed, the cut's install is refused by brew (truefit's brew
/// fault `upgrade-refused`): the cut fails at once with brew's words, not
/// waited for as a lock, and is a finding; its tag stays on origin, and once
/// brew installs that version the next tick reads it back, with no new cut.
#[tokio::test]
async fn a_cut_whose_install_brew_refuses_after_its_tag_fails_at_once_keeps_the_tag_and_is_read_back() {
    let w = World::new();
    w.host.programs.brew.lock().unwrap().installed.insert("web".into(), "0.0.9".into());
    w.host.programs.fault("upgrade-refused", true);
    let t = cut_after(&w, &[]).await;
    let cut = t.lines.iter().find(|l| l["cut"] == "web").expect("a cut ran");
    let why = cut["failed"].as_str().expect("the cut fails");
    assert!(why.contains("installing web failed") && why.contains("curl"), "{why}");
    assert_eq!(w.host.brewed().iter().filter(|b| *b == "upgrade web").count(), 1, "not waited for as a lock");
    let tag = w.remote_tip("web", "v0.1.0^{commit}");
    assert!(w.finding("cut:web:v0.1.0").await.is_some(), "{:?}", w.findings().await);
    assert_eq!(w.host.programs.brew.lock().unwrap().installed["web"], "0.0.9");

    w.host.programs.fault("upgrade-refused", false);
    w.host.programs.brew.lock().unwrap().installed.insert("web".into(), "0.1.0".into());
    let t = w.tick().await;
    let read = t.lines.iter().find(|l| l["cut"] == "web").expect("the failure is read back");
    assert_eq!((&read["read_back"], &read["commit"]), (&json!(true), &json!(tag)), "{read}");
    assert_eq!(w.finding("cut:web:v0.1.0").await, None);
}

/// A cut still locked past the bound fails naming the holder; the brew
/// that held the lock then installed that version: the next tick reads the
/// install back and clears the failure, without a new cut (factorium#185).
#[tokio::test]
async fn a_cut_still_locked_past_the_bound_fails_naming_the_holder_and_is_cleared_once_installed_anyway() {
    let w = World::new();
    w.host.programs.brew.lock().unwrap().installed.insert("web".into(), "0.0.9".into());
    w.host.programs.brew.lock().unwrap().locked = u32::MAX;
    *w.host.procs.lock().unwrap() = [
        (101, "/usr/sbin/sshd"),
        (4242, "/h/homebrew/Library/Homebrew/vendor/ruby/bin/ruby brew.rb upgrade sunfmin/tap/web"),
        (300, "vim web"),
        (301, "/h/homebrew/bin/brew upgrade api"),
    ]
    .into_iter()
    .map(|(pid, command)| Proc { pid, command: command.into(), ..Proc::default() })
    .collect();
    let t = cut_after(&w, &[2, 4, 8, 16, 30, 30]).await;
    let cut = t.lines.iter().find(|l| l["cut"] == "web").expect("a cut ran");
    let why = cut["failed"].as_str().expect("the cut fails");
    assert!(why.contains("has already locked") && why.contains("still locked after 90s"), "{why}");
    assert!(why.contains("held by 4242 ") && why.contains("upgrade sunfmin/tap/web"), "it names the holder: {why}");
    for other in ["sshd", "vim", "api"] {
        assert!(!why.contains(other), "only brew's processes on the formula: {why}");
    }
    assert_eq!(w.host.brewed().iter().filter(|b| *b == "upgrade web").count(), 7);
    assert_eq!(cut["installed"], json!(null));
    let finding = || async { w.finding("cut:web:v0.1.0").await.is_some() };
    assert!(finding().await, "{:?}", w.findings().await);
    // Still not installed: the next tick reads it back beside it, and the one after, which
    // collects that, leaves the failure as it is.
    for _ in 0..2 {
        let t = w.tick().await;
        assert!(!t.lines.iter().any(|l| l["cut"] == "web"), "{:?}", t.lines);
    }
    assert!(finding().await, "it still fails: {:?}", w.findings().await);
    // The other brew installs it and frees the lock.
    {
        let mut brew = w.host.programs.brew.lock().unwrap();
        brew.locked = 0;
        brew.installed.insert("web".into(), "0.1.0".into());
    }
    let upgrades = || w.host.brewed().iter().filter(|b| *b == "upgrade web").count();
    let before = upgrades();
    let t = w.tick().await;
    let read = t.lines.iter().find(|l| l["cut"] == "web").expect("the failure is read back");
    assert_eq!(
        (&read["version"], &read["read_back"], &read["installed"]),
        (&json!("v0.1.0"), &json!(true), &json!("web"))
    );
    assert_eq!(upgrades(), before, "no new cut, no new install");
    assert!(!finding().await, "{:?}", w.findings().await);
    let t = w.tick().await;
    assert!(!t.lines.iter().any(|l| l["cut"] == "web"), "the line counts as cut: {:?}", t.lines);
}

/// web with #1 landed and waiting for its promotion's bound (#2 keeps the checkout busy), once
/// someone pushed `file` (`text`) to the base by hand: the base commit they pushed. Each of
/// `on_proving` (a file, its text) is pushed to proving after #1 lands.
async fn moved_outside(w: &World, on_proving: &[(&str, &str)], file: &str, text: &str) -> String {
    w.checkout("web").await;
    w.kit().await;
    let why = w.app.promote("web").await.unwrap()["why"].as_str().unwrap().to_string();
    assert!(why.contains("nothing to promote"), "{why}");
    w.app.settings_set(Some("silent_bound"), Some(100_000)).await.unwrap();
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    w.app.issue_add("web", "b", "body", false, &[]).await.unwrap();
    w.tick().await;
    w.tick().await;
    w.lands("web", 1, "a").await;
    for (file, text) in on_proving {
        w.push_by_hand("web", "proving", file, text);
    }
    w.push_by_hand("web", "main", file, text);
    w.advance(61);
    w.remote_tip("web", "main")
}

#[tokio::test]
async fn a_base_moved_outside_factorium_is_merged_into_proving_gated_and_promoted() {
    let w = World::new();
    let moved = moved_outside(&w, &[], "hotfix", "x").await;
    let proving = w.remote_tip("web", "proving");
    let t = w.tick().await;
    let done = t.lines.iter().find(|l| l["promoted"] == "web").unwrap_or_else(|| panic!("{:?}", t.lines));
    // The base fast-forwarded to a merge of it onto proving, which proving holds too.
    let tip = done["tip"].as_str().unwrap();
    assert_eq!((w.remote_tip("web", "main"), w.remote_tip("web", "proving")), (tip.to_string(), tip.to_string()));
    let remote = w.dir.join("remotes/web.git");
    let parents = w.git(&remote, &["rev-list", "--parents", "-n1", tip]).unwrap();
    assert_eq!(
        parents.split(' ').skip(1).collect::<Vec<_>>(),
        [proving.as_str(), moved.as_str()],
        "a merge, no rebase"
    );
    let subject = w.git(&remote, &["log", "-1", "--format=%s", tip]).unwrap();
    assert!(subject.contains("Merge main (moved outside factorium"), "{subject}");
    // Both gates ran on it, and the promotion records what it merged.
    assert_eq!(done["gated"], "fast gate and slow steps", "{done}");
    let merged = &done["merged"];
    assert_eq!((&merged["base"], &merged["onto"]), (&json!(moved), &json!(proving)), "{done}");
    assert!(merged["commits"][0].as_str().unwrap().ends_with("write hotfix"), "{done}");
    let why = w.app.promote("web").await.unwrap()["why"].as_str().unwrap().to_string();
    assert!(why.contains("nothing to promote"), "#1 is promoted with the merge: {why}");
    assert!(findings(&w.app.doctor().await.unwrap()).is_empty());
}

/// A base moved outside factorium whose merge conflicts only in a record the gate
/// regenerates takes proving's copy, and the merge is amended with the record as the
/// gate wrote it on the merge before it is pushed.
#[tokio::test]
async fn a_base_moved_outside_conflicting_only_in_a_regenerated_record_is_promoted_with_the_gates_record() {
    let w = World::new();
    let toml = "[gate]\nfast = \"git log -1 --format=%P > gen.json\"\nregenerated = [\"gen.json\"]\n";
    let moved = moved_outside(&w, &[("factorium.toml", toml), ("gen.json", "theirs\n")], "gen.json", "hotfix\n").await;
    let t = w.tick().await;
    let done = t.lines.iter().find(|l| l["promoted"] == "web").unwrap_or_else(|| panic!("{:?}", t.lines));
    let tip = done["tip"].as_str().unwrap();
    assert_eq!((w.remote_tip("web", "main"), w.remote_tip("web", "proving")), (tip.to_string(), tip.to_string()));
    let remote = w.dir.join("remotes/web.git");
    let parents = w.git(&remote, &["log", "-1", "--format=%P", tip]).unwrap();
    assert!(parents.trim().ends_with(&moved), "a merge of the moved base: {parents}");
    let record = w.git(&remote, &["show", &format!("{tip}:gen.json")]).unwrap();
    assert_eq!(record.trim(), parents.trim(), "the record as the gate wrote it on the merge");
    let said = w.git(&remote, &["log", "-1", "--format=%B", tip]).unwrap();
    assert!(said.starts_with("Merge main (moved outside factorium"), "{said}");
    assert!(said.contains("Regenerated by the gate on the merge, from proving's copy: gen.json"), "{said}");
}

#[tokio::test]
async fn a_base_moved_outside_that_does_not_merge_into_proving_turns_promotion_red_and_stays() {
    let w = World::new();
    // #1 wrote `a` too: the two conflict.
    let moved = moved_outside(&w, &[], "a", "theirs").await;
    let proving = w.remote_tip("web", "proving");
    let t = w.tick().await;
    let red = t.lines.iter().find(|l| l["promotion"] == "web").expect("a promotion ran");
    let why = red["red"].as_str().unwrap();
    assert!(why.contains("moved outside factorium") && why.contains("conflicts in: a"), "{red}");
    assert_eq!((w.remote_tip("web", "main"), w.remote_tip("web", "proving")), (moved, proving), "nothing pushed");
    let doctor = w.app.doctor().await.unwrap();
    assert!(findings(&doctor)[0]["what"].as_str().unwrap().contains("conflicts in: a"), "{doctor}");
    assert!(w.tick().await.lines.is_empty(), "the same tip is not tried again");
}

#[tokio::test]
async fn a_base_moved_outside_whose_merge_is_red_at_its_fast_gate_turns_promotion_red() {
    let w = World::new();
    let moved = moved_outside(&w, &[], "RED", "x").await;
    let proving = w.remote_tip("web", "proving");
    let t = w.tick().await;
    let red = t.lines.iter().find(|l| l["promotion"] == "web").expect("a promotion ran");
    assert!(red["red"].as_str().unwrap().starts_with("fast gate and slow steps"), "{red}");
    assert_eq!((w.remote_tip("web", "main"), w.remote_tip("web", "proving")), (moved, proving), "nothing pushed");
    assert!(w.tick().await.lines.is_empty(), "red on the proving tip: not tried again");
}

#[tokio::test]
async fn proving_ahead_with_nothing_landed_is_gated_promoted_and_cut_by_hand_or_on_a_quiet_fetch() {
    for by_hand in [true, false] {
        let w = World::new();
        w.checkout("web").await;
        w.kit().await;
        w.tick().await;
        let (toml, log) = logging(&w, false);
        w.push_by_hand("web", "proving", "factorium.toml", &format!("{toml}[cut]\nsteps = ['true']\n"));
        let tip = w.remote_tip("web", "proving");
        if by_hand {
            let done = w.app.promote("web").await.unwrap();
            assert_eq!(done["tip"], tip, "{done}");
            assert_eq!(w.app.cut("web").await.unwrap()["version"], "v0.1.0");
        } else {
            assert!(w.tick().await.lines.is_empty());
            w.advance(61);
            let t = w.tick().await;
            assert!(t.lines.iter().any(|l| l["promoted"] == "web" && l["tip"] == tip), "{:?}", t.lines);
            assert!(t.lines.iter().any(|l| l["cut"] == "web" && l["version"] == "v0.1.0"), "{:?}", t.lines);
        }
        assert_eq!(ran(&log), "fast\nslow\n");
        assert_eq!(w.remote_tip("web", "main"), tip);
        assert_eq!(w.app.promote("web").await.unwrap()["why"], "nothing to promote");
        assert!(w.app.cut("web").await.unwrap()["cut"].is_null());
    }
}

#[tokio::test]
async fn proving_ahead_with_nothing_landed_stays_red_until_proving_moves() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    let base = w.remote_tip("web", "main");
    w.push_by_hand("web", "proving", "factorium.toml", "[gate]\nfast = 'false'\n");
    let red = w.tick().await;
    assert!(red.lines.iter().any(|l| l["promotion"] == "web" && l["red"].is_string()), "{:?}", red.lines);
    w.advance(61);
    assert!(w.tick().await.lines.is_empty());
    assert_eq!(w.remote_tip("web", "main"), base);
    assert!(w.app.cut("web").await.unwrap()["cut"].is_null());
    w.push_by_hand("web", "proving", "factorium.toml", "[gate]\nfast = 'true'\n");
    w.advance(61);
    assert!(w.tick().await.lines.iter().any(|l| l["promoted"] == "web"));
    assert_eq!(w.remote_tip("web", "main"), w.remote_tip("web", "proving"));
}

#[tokio::test]
async fn proving_ahead_with_nothing_landed_still_owes_a_cut_after_a_lost_base_push_answer() {
    let w = World::new();
    w.checkout("web").await;
    w.push_by_hand("web", "proving", "outside", "x");
    w.lose_next_push("web");
    assert!(w.app.promote("web").await.unwrap()["retry"].is_string());
    assert_eq!(w.remote_tip("web", "main"), w.remote_tip("web", "proving"));
    assert_eq!(w.app.promote("web").await.unwrap()["promoted"], "web");
    assert_eq!(w.app.cut("web").await.unwrap()["version"], "v0.1.0");
}

/// web with nothing landed, its proving level with its base, once someone pushed `file` to the
/// base by hand: the base commit they pushed, and the proving tip.
async fn moved_alone(w: &World, file: &str) -> (String, String) {
    w.checkout("web").await;
    w.kit().await;
    w.push_by_hand("web", "main", file, "x");
    (w.remote_tip("web", "main"), w.remote_tip("web", "proving"))
}

#[tokio::test]
async fn a_base_moved_outside_with_nothing_landed_is_promoted_by_the_next_tick_and_cut() {
    let w = World::new();
    let (moved, proving) = moved_alone(&w, "hotfix").await;
    let t = w.tick().await;
    let done = t.lines.iter().find(|l| l["promoted"] == "web").unwrap_or_else(|| panic!("{:?}", t.lines));
    let tip = done["tip"].as_str().unwrap();
    assert_eq!((w.remote_tip("web", "main"), w.remote_tip("web", "proving")), (tip.to_string(), tip.to_string()));
    let merged = &done["merged"];
    assert_eq!((&merged["base"], &merged["onto"]), (&json!(moved), &json!(proving)), "{done}");
    assert!(merged["commits"][0].as_str().unwrap().ends_with("write hotfix"), "{done}");
    assert_eq!(done["gated"], "fast gate and slow steps", "{done}");
    // Idle: the merge is cut as any promotion, by the same tick or the next.
    let cut = |t: &factorium::Tick| t.lines.iter().any(|l| l["cut"] == "web" && l["version"] == "v0.1.0");
    assert!(cut(&t) || cut(&w.tick().await), "{:?}", t.lines);
    assert!(w.tick().await.lines.is_empty(), "nothing owed once cut");
}

#[tokio::test]
async fn a_base_moved_outside_with_nothing_landed_is_promoted_and_cut_by_hand() {
    let w = World::new();
    let (moved, _) = moved_alone(&w, "hotfix").await;
    let done = w.app.promote("web").await.unwrap();
    assert_eq!(done["promoted"], "web", "{done}");
    assert_eq!(done["merged"]["base"], json!(moved), "{done}");
    assert_eq!(w.remote_tip("web", "main"), done["tip"].as_str().unwrap());
    let cut = w.app.cut("web").await.unwrap();
    assert_eq!((&cut["cut"], &cut["version"]), (&json!("web"), &json!("v0.1.0")), "{cut}");
}

#[tokio::test]
async fn a_base_moved_outside_with_nothing_landed_whose_merge_is_red_pushes_nothing_and_stays_red() {
    let w = World::new();
    let (moved, proving) = moved_alone(&w, "RED").await;
    let t = w.tick().await;
    let red = t.lines.iter().find(|l| l["promotion"] == "web").unwrap_or_else(|| panic!("{:?}", t.lines));
    assert!(red["red"].as_str().unwrap().starts_with("fast gate and slow steps"), "{red}");
    assert_eq!(
        (w.remote_tip("web", "main"), w.remote_tip("web", "proving")),
        (moved, proving.clone()),
        "nothing pushed"
    );
    assert!(w.tick().await.lines.is_empty(), "red on the proving tip: not tried again");
    let doctor = w.app.doctor().await.unwrap();
    assert!(
        findings(&doctor).iter().any(|f| f["key"] == format!("promotion:web:{proving}")),
        "a base ahead of proving stays red even though proving is an ancestor of the base: {doctor}"
    );
    let why = w.app.cut("web").await.unwrap()["why"].as_str().unwrap().to_string();
    assert!(why.contains("nothing promoted"), "{why}");
}

fn line_state(w: &World, checkout: &str) -> Line {
    let stream = format!("line/{}", factorium_domain::line_id(checkout));
    let db = rusqlite::Connection::open(&w.db).unwrap();
    let mut rows = db.prepare("SELECT kind, data FROM events WHERE stream = ?1 ORDER BY seq").unwrap();
    let mut line = Line::default();
    for row in rows.query_map([stream], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).unwrap() {
        let (kind, data) = row.unwrap();
        let data: serde_json::Value = serde_json::from_str(&data).unwrap();
        let raw = if data.is_null() { json!({ "type": kind }) } else { json!({ "type": kind, "data": data }) };
        line.apply(serde_json::from_value::<LineEvent>(raw).unwrap());
    }
    line
}

#[tokio::test]
async fn a_red_promotion_clears_once_origins_base_reaches_the_red_proving_tip() {
    for by_hand in [false, true] {
        let w = World::new();
        let checkout = w.checkout("web").await;
        w.kit().await;
        w.push_by_hand("web", "proving", "factorium.toml", "[gate]\nfast = 'false'\n");
        let tip = w.remote_tip("web", "proving");
        let key = format!("promotion:web:{tip}");
        let red = w.tick().await;
        assert!(red.lines.iter().any(|l| l["promotion"] == "web" && l["red"].is_string()), "{:?}", red.lines);
        // Genuine red: origin/main has not reached tip, so doctor and no_cut still report it.
        w.advance(61);
        assert!(w.tick().await.lines.is_empty());
        let doctor = w.app.doctor().await.unwrap();
        assert!(findings(&doctor).iter().any(|f| f["key"] == key), "{doctor}");
        assert!(line_state(&w, "web").no_cut(0).is_some_and(|n| matches!(n, NoCut::Stopped(s) if s.contains(&tip))));

        // Another host promotes the same tip to origin/main, leaving origin/main == origin/proving.
        w.git(&w.dir.join("remotes/web.git"), &["update-ref", "refs/heads/main", &tip]).unwrap();
        if by_hand {
            let answer = w.app.promote("web").await.unwrap();
            assert_eq!(answer["why"], "nothing to promote", "{answer}");
        } else {
            // Even before the next tick clears the event, doctor hides a fetched red tip already on base.
            w.git(&checkout, &["fetch", "-q", "origin", "main", "proving"]).unwrap();
            let doctor = w.app.doctor().await.unwrap();
            assert!(!findings(&doctor).iter().any(|f| f["key"] == key), "{doctor}");
            w.advance(61);
            let t = w.tick().await;
            assert!(t.lines.iter().any(|l| l["promotion"] == "web" && l["cleared_red"] == tip), "{:?}", t.lines);
            assert!(w.tick().await.lines.is_empty(), "cleared once");
        }
        let doctor = w.app.doctor().await.unwrap();
        assert!(!findings(&doctor).iter().any(|f| f["key"] == key), "{doctor}");
        assert_eq!(line_state(&w, "web").no_cut(0), None);
    }
}

#[tokio::test]
async fn a_manual_cut_leaves_a_reached_red_for_a_promotion_or_tick_to_clear() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    w.push_by_hand("web", "proving", "factorium.toml", "[gate]\nfast = 'false'\n");
    let tip = w.remote_tip("web", "proving");
    w.tick().await;
    assert_eq!(line_state(&w, "web").red.map(|(t, _)| t), Some(tip.clone()));
    w.git(&w.dir.join("remotes/web.git"), &["update-ref", "refs/heads/main", &tip]).unwrap();
    w.app.cut("web").await.unwrap();
    assert_eq!(line_state(&w, "web").red.map(|(t, _)| t), Some(tip), "only a manual promotion clears it");
}

#[test]
fn clear_red_command_clears_only_the_matching_red_tip() {
    use factum::{By, Command, Instant};
    let (by, now) = (By::Principal("test".into()), Instant(0));
    let decide = |red: Option<(&str, &str)>, tip: &str| {
        let s = Line { red: red.map(|(t, w)| (t.into(), w.into())), ..Default::default() };
        line::ClearRed::decide(&s, &line::Tip { checkout: "web".into(), tip: tip.into() }, &by, now)
            .unwrap()
            .events
            .len()
    };
    assert_eq!(decide(Some(("t1", "red")), "t1"), 1);
    assert_eq!(decide(Some(("t2", "red")), "t1"), 0);
    assert_eq!(decide(None, "t1"), 0);
}

#[tokio::test]
async fn a_base_moved_outside_with_nothing_landed_whose_base_push_fails_is_promoted_again_and_cut() {
    let w = World::new();
    let (moved, _) = moved_alone(&w, "hotfix").await;
    // origin refuses a push of the base, not of proving (a network failing between the two).
    let hook = w.dir.join("remotes/web.git/hooks/update");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\n[ \"$1\" != refs/heads/main ]\n").unwrap();
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let tried = w.app.promote("web").await.unwrap();
    assert!(tried["retry"].is_string(), "{tried}");
    let merge = w.remote_tip("web", "proving");
    assert_eq!(w.remote_tip("web", "main"), moved, "proving took the merge, the base did not move: {tried}");
    std::fs::remove_file(&hook).unwrap();
    // Nothing landed, the base an ancestor of proving: the merge recorded is promoted still.
    let t = w.tick().await;
    let done = t.lines.iter().find(|l| l["promoted"] == "web").unwrap_or_else(|| panic!("{:?}", t.lines));
    assert_eq!((done["tip"].as_str().unwrap(), w.remote_tip("web", "main")), (merge.as_str(), merge.clone()), "{done}");
    let cut = |t: &factorium::Tick| t.lines.iter().any(|l| l["cut"] == "web" && l["version"] == "v0.1.0");
    assert!(cut(&t) || cut(&w.tick().await), "{:?}", t.lines);
    assert!(w.tick().await.lines.is_empty(), "nothing owed once cut");
}

#[tokio::test]
async fn a_checkouts_landings_stack_the_first_to_ask_at_the_bottom_and_land_in_one_push() {
    let w = World::new();
    w.two_at_work().await;
    for n in [2, 1] {
        let wk = w.worker_on("web", n).await;
        w.done(&wk, &format!("f{n}"), "x").await;
        w.advance(1);
    }
    let t = w.tick().await;
    let landed: Vec<_> = t.landed.iter().map(|l| l["landed"].clone()).collect();
    assert_eq!(landed, [json!("web#2"), json!("web#1")], "#2 asked first: {:?}", t.landed);
    assert_eq!(w.remote_tip("web", "proving"), t.landed[1]["commit"].as_str().unwrap(), "#1 merged onto #2");
    // Idle once both land: one promotion takes both landings and, nothing left unpromoted, cuts.
    assert!(t.lines.iter().any(|l| l["promoted"] == "web"), "{:?}", t.lines);
    assert!(t.lines.iter().any(|l| l["cut"] == "web" && l["version"] == "v0.1.0"), "{:?}", t.lines);
}

#[tokio::test]
async fn a_worker_waiting_for_the_watch_leaves_its_checkout_idle() {
    let w = World::new();
    w.two_at_work().await;
    let wk = w.worker_on("web", 2).await;
    w.app.worker_escalate(id(&wk), "which API version?").await.unwrap();
    let landed = w.lands("web", 1, "a").await.commit;
    assert_eq!(w.remote_tip("web", "main"), landed, "promoted at once: #2 only waits");
}

#[tokio::test]
async fn an_idle_cut_waits_until_everything_landed_is_promoted() {
    let w = World::new();
    // #2 keeps working all along: it is never silent.
    w.two_at_work().await;
    let main = w.remote_tip("web", "main");
    let landed = w.lands("web", 1, "a").await.commit;
    assert_eq!(w.remote_tip("web", "main"), main, "#2 still works: not idle");
    w.advance(29);
    assert!(w.tick().await.lines.is_empty(), "busy, within the bound less the hold bound");
    w.advance(2);
    let t = w.tick().await;
    assert!(t.lines.iter().any(|l| l["promoted"] == "web"), "{:?}", t.lines);
    assert_eq!(w.remote_tip("web", "main"), landed);
    assert!(!t.lines.iter().any(|l| l["cut"] == "web"), "#2 still works: a cut waits for idle or its own bound");
    // #2 lands a change whose slow gate is red: idle, but not all promoted.
    w.lands("web", 2, "SLOWRED").await;
    w.tick().await;
    assert!(w.git(&w.dir.join("remotes/web.git"), &["rev-parse", "v0.1.0"]).is_err(), "no version is cut");
    // Its own bound passed, it is cut whatever is unpromoted.
    w.advance(24 * 60);
    w.tick().await;
    assert!(w.git(&w.dir.join("remotes/web.git"), &["rev-parse", "v0.1.0"]).is_ok(), "cut once the bound passed");
}

#[tokio::test]
async fn a_checkout_is_idle_and_its_landings_unheld_whatever_another_checkout_s_workers_and_hold_do() {
    let w = World::new();
    w.checkout("api").await;
    w.checkout("web").await;
    w.kit().await;
    w.app.issue_add("api", "a", "body", false, &[]).await.unwrap();
    w.app.issue_add("web", "w", "body", false, &[]).await.unwrap();
    w.tick().await;
    w.tick().await;
    // api's worker works on; web's lands, and web is idle.
    let web = w.worker_on("web", 1).await;
    w.done(&web, "w", "x").await;
    let t = w.tick().await;
    assert!(t.lines.iter().any(|l| l["promoted"] == "web"), "{:?}", t.lines);
    // web is held: api's landing is not.
    w.app.hold("web", Some("repairs"), false, None).await.unwrap();
    let api = w.worker_on("api", 1).await;
    w.done(&api, "a", "x").await;
    assert_eq!(w.tick().await.landed[0]["landed"], "api#1");
    assert_eq!(w.app.hold("api", None, false, None).await.unwrap()["held"], json!(null));
}

/// The app reads a worker before it asks to land it or end it; the worker
/// may end in between (the daemon's tick, the watch). The command itself
/// refuses a worker that never started or has ended, so nothing is recorded
/// on it.
#[test]
fn landing_or_ending_a_worker_that_is_gone_is_refused_by_the_command_itself() {
    use factorium_domain::worker::{
        AskLanding, At, Because, EndWorker, GreenLanding, Of, Red, RedLanding, Status, Worker,
    };
    use factum::{By, Command, Instant};
    let worker = factum::Uuid::now_v7();
    let ended = Worker { started: Some(Default::default()), status: Status::Ended, ..Default::default() };
    let (by, now) = (By::Principal("test".into()), Instant(0));
    let refused = |r: Result<_, factum::Rejection>| r.map(drop).unwrap_err().code;
    for (state, code) in [(&Worker::default(), "no_worker"), (&ended, "ended")] {
        assert_eq!(refused(AskLanding::decide(state, &Of { worker }, &by, now)), code);
        let land = At { worker, sha: "c".into() };
        assert_eq!(refused(GreenLanding::decide(state, &land, &by, now)), code);
        let why = Because { worker, why: "x".into() };
        assert_eq!(refused(EndWorker::decide(state, &why, &by, now)), code);
    }
    // A live worker that has not asked to land takes no landing, green or red.
    let working = Worker { started: Some(Default::default()), ..Default::default() };
    assert_eq!(refused(GreenLanding::decide(&working, &At { worker, sha: "c".into() }, &by, now)), "not_landing");
    let (kind, files) = (factorium_domain::worker::RedKind::GateRed, Vec::new());
    let red = Red { worker, why: "x".into(), kind, files, tip: None, moved: false, moved_max: 0 };
    assert_eq!(refused(RedLanding::decide(&working, &red, &by, now)), "not_landing");
}

#[tokio::test]
async fn a_gate_reading_tags_sees_origins_tags_in_the_line_s_work_dirs() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    // Both gates describe the tip by its tags once `DESCRIBE` exists.
    let describe = "test ! -e DESCRIBE || git describe --tags";
    let toml = format!("[gate]\nfast = \"{describe}\"\nslow = \"{describe}\"\n");
    let clone = w.land_by_hand("web", "factorium.toml", &toml);
    // #1 lands and is promoted while origin has no tag.
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    w.tick().await;
    w.lands("web", 1, "a").await;
    // Origin gets a tag; #2's gates describe the tip by it.
    w.git(&clone, &["tag", "-a", "v0.0.9", "-m", "v0.0.9", "HEAD"]).unwrap();
    w.git(&clone, &["push", "-q", "origin", "v0.0.9"]).unwrap();
    w.app.issue_add("web", "b", "body", false, &[]).await.unwrap();
    w.tick().await;
    let landed = w.lands("web", 2, "DESCRIBE").await.commit;
    assert_eq!(w.remote_tip("web", "main"), landed, "the slow gate is green on proving");
}

/// A gate step that reads the tracker (`issue show --brief`, as a repo's
/// gate asks the state of the issues it names) answers the same under a
/// worker's `worker gate`, whose process carries the worker's environment,
/// as in the landing's gate, which carries none: once a worker's run went
/// red there, `guarded`, while the landing's found what it could not see.
#[tokio::test]
async fn a_gate_step_reading_the_tracker_answers_the_same_under_worker_gate_as_in_the_landing() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    let (dir, under) = (w.dir.display(), w.dir.join("under-worker"));
    let reads = w.dir.join("reads.sh");
    let script = format!(
        "unset FACTORIUM_WORKER FACTORIUM_WATCH\n\
         if [ -s {dir}/under-worker ]; then export FACTORIUM_WORKER=\"$(cat {dir}/under-worker)\"; fi\n\
         FACTORIUM_DB='{db}' '{bin}' issue show web 1 --brief > {dir}/answer || {{ cat {dir}/answer; exit 1; }}\n\
         grep -o '\"title\": \"[^\"]*\"' {dir}/answer >> {dir}/read\n",
        db = w.db.display(),
        bin = env!("CARGO_BIN_EXE_factorium"),
    );
    std::fs::write(&reads, script).unwrap();
    w.land_by_hand("web", "factorium.toml", &format!("[gate]\nfast = \"sh {}\"\n", reads.display()));
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    w.tick().await;
    let wk = w.worker_on("web", 1).await;
    w.commit(&worktree(&wk), "a", "x");
    std::fs::write(&under, wk["worker"].as_str().unwrap()).unwrap();
    let gate = w.app.worker_gate(id(&wk)).await.unwrap();
    assert_eq!(gate["green"], true, "the worker's gate run reads the tracker: {gate}");
    std::fs::remove_file(&under).unwrap();
    // Another commit, so the landing gates a tree the worker's run did not.
    w.done(&wk, "b", "x").await;
    let t = w.tick().await;
    assert_eq!(t.landed[0]["landed"], "web#1", "{t:?}");
    let read = std::fs::read_to_string(w.dir.join("read")).unwrap();
    assert_eq!(read, "\"title\": \"a\"\n\"title\": \"a\"\n", "one answer under the worker, the same in the landing");
}

/// A promotion of a base moved outside merged onto the proving tip promotes the landings up to the
/// tip it merged onto, and the merge itself when a landing lands as it (merged onto it already:
/// models/Line.tla, PromRecord); one landed onto the merge since waits for the next.
#[test]
fn a_promoted_merge_of_the_base_promotes_up_to_what_it_merged_onto_or_itself() {
    let merged = || Some(line::Merged { base: "o".into(), onto: "a".into(), commits: vec!["o write x".into()] });
    let mut l = Line::default();
    l.apply(LineEvent::Landed { number: 1, commit: "a".into(), at: 0 });
    l.apply(LineEvent::Landed { number: 2, commit: "b".into(), at: 1 });
    l.apply(LineEvent::Promoted { tip: "m".into(), at: 2, gated: None, by_hand: None, landed: None, merged: merged() });
    assert_eq!(l.unpromoted.iter().map(|x| x.commit.as_str()).collect::<Vec<_>>(), ["b"], "b is on the merge");
    let uncut: Vec<_> = l.uncut.iter().map(|x| (x.number, x.commit.as_str())).collect();
    assert_eq!(uncut, [(1, "a")], "a merge that promotes a landing owes no cut of its own");
    let mut l = Line::default();
    l.apply(LineEvent::Landed { number: 1, commit: "a".into(), at: 0 });
    l.apply(LineEvent::Landed { number: 1, commit: "m".into(), at: 1 });
    l.apply(LineEvent::Promoted { tip: "m".into(), at: 2, gated: None, by_hand: None, landed: None, merged: merged() });
    assert!(l.unpromoted.is_empty(), "{:?}", l.unpromoted);
}

#[test]
fn a_landing_during_an_outside_tips_gate_waits_for_its_own_promotion() {
    let mut l = Line::default();
    l.apply(LineEvent::Landed { number: 1, commit: "later".into(), at: 1 });
    l.apply(LineEvent::Promoted {
        tip: "outside".into(),
        at: 2,
        gated: None,
        by_hand: None,
        merged: None,
        landed: Some(0),
    });
    assert_eq!(l.uncut[0].number, line::OUTSIDE);
    assert_eq!(l.unpromoted[0].commit, "later");
}

/// A failed cut is owed again only once a commit other than the one it was cut from is promoted.
#[test]
fn a_failed_cut_waits_for_a_newer_promotion() {
    let mut l = Line::default();
    l.apply(LineEvent::Landed { number: 1, commit: "a".into(), at: 0 });
    l.apply(LineEvent::Promoted { tip: "a".into(), at: 0, gated: None, by_hand: None, landed: None, merged: None });
    let (version, why, commit) = ("v0.1.0".to_string(), "x".to_string(), Some("a".to_string()));
    l.apply(LineEvent::CutFailed { version, why, commit, retry_from: None, no_room: false });
    l.apply(LineEvent::Promoted { tip: "a".into(), at: 1, gated: None, by_hand: None, landed: None, merged: None });
    assert!(l.cut_failed.is_some(), "the same commit holds no fix");
    l.apply(LineEvent::Landed { number: 2, commit: "b".into(), at: 2 });
    l.apply(LineEvent::Promoted { tip: "b".into(), at: 3, gated: None, by_hand: None, landed: None, merged: None });
    assert!(l.cut_failed.is_none());
    let bounds = Bounds { promotion: 10, cut: 10, lead: 0, cut_retry: 0 };
    let look = Look { now: 4, idle: true, asks: Vec::new(), bounds, by_hand: false };
    assert!(l.due(Move::Cut, &look, || Err::<line::Tips, ()>(())) == Ok(Ok(Due::Cut)));
}

/// A cut that failed in a step tries once more `cut_retry` later; a `cut_retry` of 0 tries no more.
#[test]
fn a_cut_failed_in_a_step_is_due_once_its_retry_passes_and_never_at_a_retry_of_0() {
    let mut l = Line::default();
    l.apply(LineEvent::Landed { number: 1, commit: "a".into(), at: 0 });
    l.apply(LineEvent::Promoted { tip: "a".into(), at: 0, gated: None, by_hand: None, landed: None, merged: None });
    let (version, why, commit) = ("v0.1.0".to_string(), "x".to_string(), Some("a".to_string()));
    l.apply(LineEvent::CutFailed { version, why, commit, retry_from: Some(10), no_room: false });
    let due = |cut_retry, now| {
        let bounds = Bounds { promotion: 1000, cut: 1000, lead: 0, cut_retry };
        let look = Look { now, idle: true, asks: Vec::new(), bounds, by_hand: false };
        l.due(Move::Cut, &look, || Err::<line::Tips, ()>(())).unwrap()
    };
    let failed = |retry_at| Err(NotDue::CutFailed { version: "v0.1.0".into(), why: "x".into(), retry_at });
    assert_eq!(due(5, 14), failed(Some(15)), "not before its wait passed");
    assert_eq!(due(5, 15), Ok(Due::Cut), "due once it has");
    assert_eq!(due(0, 10), failed(None), "a retry of 0 tries no more");
    assert_eq!(due(0, 500), failed(None), "however long after");
}

/// A base moved outside factorium is something to promote on its own: with nothing landed, its
/// promotion is due at once, busy or not, and the merge it records is owed a cut.
#[test]
fn a_base_moved_outside_with_nothing_landed_is_due_at_once_and_its_merge_owed_a_cut() {
    let mut l = Line::default();
    let bounds = Bounds { promotion: 1000, cut: 1000, lead: 0, cut_retry: 0 };
    let look = Look { now: 4, idle: false, asks: Vec::new(), bounds, by_hand: false };
    let tips = |base_moved| move || Ok::<_, ()>(line::Tips { proving: "p".into(), base_moved, proving_ahead: false });
    assert_eq!(l.due(Move::Promote, &look, tips(false)), Ok(Err(NotDue::NothingToPromote)));
    assert_eq!(l.due(Move::Promote, &look, tips(true)), Ok(Ok(Due::Promote("p".into()))));
    let merged = line::Merged { base: "b".into(), onto: "p".into(), commits: vec!["b fix".into()] };
    l.apply(LineEvent::Promoted {
        tip: "m".into(),
        at: 4,
        gated: None,
        by_hand: None,
        landed: None,
        merged: Some(merged),
    });
    assert_eq!(l.uncut.iter().map(|x| (x.number, x.commit.as_str())).collect::<Vec<_>>(), [(line::OUTSIDE, "m")]);
    let idle = Look { now: 5, idle: true, asks: Vec::new(), bounds, by_hand: false };
    assert_eq!(l.due(Move::Cut, &idle, tips(false)), Ok(Ok(Due::Cut)));
}

/// Each fetch from origin of `checkout` and of the work dirs made from it, from now on, one line
/// in the file answered: the refs it asked for (protocol v2's `ref-prefix`), told by origin's
/// upload-pack's stand-in.
fn fetches_told(w: &World, checkout: &std::path::Path) -> std::path::PathBuf {
    let (log, stand_in) = (checkout.with_extension("fetches"), checkout.with_extension("upload-pack"));
    let script = format!(
        "#!/bin/sh\nasked=$(mktemp)\ntee \"$asked\" | git upload-pack \"$@\"\n\
         echo $(grep -ao 'ref-prefix [^0]*' \"$asked\") >> '{}'\nrm -f \"$asked\"\n",
        log.display()
    );
    std::fs::write(&stand_in, script).unwrap();
    std::fs::set_permissions(&stand_in, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    w.git(checkout, &["config", "remote.origin.uploadpack", stand_in.to_str().unwrap()]).unwrap();
    log
}

/// Seen 2026-12: each cut's start fetched origin's tags inside the tick, 5-11 s each on a busy
/// host, one cut after another. Origin's version tags come only with the lines' fetch of its
/// branches, and each cut is still one past origin's newest version tag, one pushed just before
/// among them.
#[tokio::test]
async fn cuts_fetch_no_tags_of_their_own_and_cut_past_origins_newest_tag() {
    let w = World::new();
    let cuts = [("web", "v0.4.2", "v0.4.3"), ("lib", "v1.0.0", "v1.0.1")];
    let mut checkouts = Vec::new();
    for (name, ..) in cuts {
        let checkout = w.checkout(name).await;
        w.commit(&checkout, "factorium.toml", "[gate]\nfast = \"true\"\n\n[cut]\nsteps = [\"true\"]\n");
        for branch in ["main", "proving"] {
            w.git(&checkout, &["push", "-q", "origin", &format!("HEAD:refs/heads/{branch}")]).unwrap();
            w.git(&checkout, &["fetch", "-q", "origin", branch]).unwrap();
        }
        checkouts.push(checkout);
    }
    w.kit().await;
    w.app.settings_set(Some("silent_bound"), Some(1_000_000)).await.unwrap();
    for (name, ..) in cuts {
        w.app.issue_add(name, "a", "body", false, &[]).await.unwrap();
        w.tick().await;
    }
    let logs: Vec<_> = checkouts.iter().map(|c| fetches_told(&w, c)).collect();
    for ((name, before, _), checkout) in cuts.iter().zip(&checkouts) {
        w.done(&w.worker_on(name, 1).await, "a", "x").await;
        // Pushed to origin by another: the checkout has not seen it.
        w.git(&w.dir.join(format!("remotes/{name}.git")), &["tag", before, "main"]).unwrap();
        assert!(w.git(checkout, &["rev-parse", before]).is_err());
    }
    let t = w.tick().await;
    let mut started: Vec<_> = t.lines.iter().filter_map(|l| l["cut"].as_str()).collect();
    started.sort();
    assert_eq!(started, ["lib", "web"], "one tick lands, promotes and cuts both: {:?}", t.lines);
    for ((name, _, after), log) in cuts.iter().zip(&logs) {
        let tagged = w.git(&w.dir.join(format!("remotes/{name}.git")), &["rev-parse", after]);
        assert!(tagged.is_ok(), "{name} cut {after}, one past origin's newest: {:?}", t.lines);
        let fetches = std::fs::read_to_string(log).unwrap();
        let tags_alone = fetches.lines().filter(|f| f.contains("refs/tags/") && !f.contains("refs/heads/"));
        assert_eq!(tags_alone.count(), 0, "{name}: a fetch of tags alone:\n{fetches}");
    }
}
