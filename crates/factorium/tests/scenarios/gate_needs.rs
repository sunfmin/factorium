//! What a gate needs of the host (`[gate.needs]`): seen on pstack-cli, whose gate needs an ffmpeg
//! that draws text. On a host without one every landing was red inside the gate, with no word of
//! the host's lack. A need whose check fails holds the checkout's gates instead: no landing nor
//! promotion is red for it, doctor names it with the fix its check says, and the gates start
//! once it passes.

use std::path::PathBuf;

use serde_json::json;

use crate::fixture::{CLAUDE, World, bounded, id, refused};

/// Where the host "has" ffmpeg, where the gate notes that it ran, and a `factorium.toml` whose
/// gate needs the one and notes the other.
fn needing(w: &World) -> (PathBuf, PathBuf, String) {
    let (has, ran) = (w.dir.join("ffmpeg"), w.dir.join("gate-ran"));
    let check = format!("test -e {} || {{ echo 'run brew install ffmpeg-full' >&2; exit 1; }}", has.display());
    let toml =
        format!("[gate]\nfast = \"touch {}\"\n\n[gate.needs]\nffmpeg = \"{check}\"\nsh = \"true\"\n", ran.display());
    (has, ran, toml)
}

/// A few ticks, what each started beside it run to its end.
async fn ticks(w: &World) -> factorium::Tick {
    let mut all = factorium::Tick::default();
    for _ in 0..4 {
        all.then(w.tick().await);
        bounded("what runs beside the ticks ending", w.app.beside_ended()).await;
    }
    all
}

#[tokio::test]
async fn a_landing_whose_gate_needs_what_the_host_lacks_waits_and_lands_once_it_is_there() {
    let w = World::new();
    let wk = w.working(CLAUDE, "a").await;
    let (has, ran, toml) = needing(&w);
    w.done(&wk, "factorium.toml", &toml).await;
    let t = ticks(&w).await;
    assert!(t.landed.is_empty() && t.failed.is_empty(), "no red: {t:?}");
    assert!(!ran.exists(), "the gate is not run");
    assert_eq!(w.workers().await[0]["status"], "landing", "its worker is not sent back to work");

    let found = w.finding("need:web:ffmpeg").await.expect("doctor names the need");
    let (what, fix) = (found["what"].as_str().unwrap(), found["fix"].as_str().unwrap());
    assert!(what.contains("web") && what.contains("`ffmpeg`") && what.contains("[gate.needs]"), "{what}");
    assert!(fix.contains("run brew install ffmpeg-full"), "{fix}");
    assert_eq!(w.finding("need:web:sh").await, None, "a need that is met");
    let d = w.doctor().await;
    assert_eq!(d["landing"][0]["stack"]["gate"], "its gate waits for what this host lacks: ffmpeg");

    // Past the stall bound the need is the one finding, not a stall beside it; a restarted
    // daemon, which has checked nothing yet, keeps it.
    w.advance(11);
    ticks(&w).await;
    let restarted = w.run();
    restarted.daemon_start().await.unwrap();
    restarted.tick().await.unwrap();
    assert!(w.finding("need:web:ffmpeg").await.is_some());
    assert_eq!(w.finding(&format!("landing:{}", id(&wk))).await, None);

    std::fs::write(&has, "").unwrap();
    w.advance(2);
    let t = w.until_landed().await;
    assert_eq!(t.landed[0]["landed"], "web#1", "{t:?}");
    assert!(ran.exists(), "its gate ran");
    assert_eq!(w.finding("need:web:ffmpeg").await, None);
}

#[tokio::test]
async fn a_landing_taken_back_takes_its_need_s_finding_with_it() {
    let w = World::new();
    let wk = w.working(CLAUDE, "a").await;
    let (_, _, toml) = needing(&w);
    w.done(&wk, "factorium.toml", &toml).await;
    ticks(&w).await;
    assert!(w.finding("need:web:ffmpeg").await.is_some());
    w.app.hold("web", Some("repairs"), false, None).await.unwrap();
    w.advance(3);
    ticks(&w).await;
    assert_eq!(w.finding("need:web:ffmpeg").await, None, "no gate asks for it");
}

#[test]
fn a_gate_by_hand_is_refused_when_its_checks_are_cancelled() {
    let w = World::new();
    // Once block_on drops its runtime, its handle cancels any new check task.
    let (wk, stopped) =
        crate::fixture::block_on(async { (w.working(CLAUDE, "a").await, tokio::runtime::Handle::current()) });
    let (has, ran, toml) = needing(&w);
    std::fs::write(has, "").unwrap();
    w.commit(&crate::fixture::worktree(&wk), "factorium.toml", &toml);

    refused(stopped.block_on(w.app.worker_gate(id(&wk))), "host_lacks");
    assert!(!ran.exists(), "the gate needs a positive check before it runs");
}

#[tokio::test]
async fn a_gate_by_hand_is_refused_and_a_promotion_waits_on_a_host_that_lacks_a_need() {
    let w = World::new();
    let wk = w.working(CLAUDE, "a").await;
    let (has, ran, toml) = needing(&w);
    w.commit(&crate::fixture::worktree(&wk), "factorium.toml", &toml);
    let gate = w.app.worker_gate(id(&wk)).await;
    let said = gate.as_ref().unwrap_err().to_string();
    assert!(said.contains("ffmpeg") && said.contains("run brew install ffmpeg-full"), "{said}");
    refused(gate, "host_lacks");

    w.push_by_hand("web", "main", "factorium.toml", &toml);
    refused(w.app.promote("web").await, "host_lacks");
    assert_eq!(w.app.checkout_show("web").await.unwrap()["name"], "web", "the key is read");
    ticks(&w).await;
    assert!(w.finding("need:web:ffmpeg").await.is_some());
    assert!(!w.finding_keys().await.iter().any(|k| k.starts_with("promotion:")), "no red");
    assert!(!ran.exists(), "no gate ran");

    std::fs::write(&has, "").unwrap();
    w.advance(2);
    ticks(&w).await;
    assert_eq!(w.remote_tip("web", "main"), w.remote_tip("web", "proving"), "promoted");
    assert!(ran.exists());
    assert_eq!(w.app.worker_gate(id(&wk)).await.unwrap()["green"], json!(true));
}

/// A need whose check finds its program missing as Homebrew installs it is checked again once the
/// install ends: the gate runs, and nothing was lacking.
#[tokio::test]
async fn a_need_missing_as_brew_installs_it_is_checked_again_and_is_no_lack() {
    let w = World::new();
    let wk = w.working(CLAUDE, "a").await;
    let link = w.dir.join("brew/bin/docfit");
    let check = format!("test -e {} || {{ echo 'sh: docfit: command not found'; exit 127; }}", link.display());
    let toml = format!("[gate]\nfast = \"true\"\n\n[gate.needs]\ndocfit = \"{check}\"\n");
    w.installed_at_the_first_wait("docfit");
    w.done(&wk, "factorium.toml", &toml).await;
    let t = ticks(&w).await;
    assert_eq!(t.landed.len(), 1, "{t:?}");
    assert_eq!(w.recorded("GateNeedsChecked"), 0, "no lack was recorded");
}
