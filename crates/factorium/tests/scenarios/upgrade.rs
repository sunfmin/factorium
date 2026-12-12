//! A host that cuts no version of factorium still upgrades it from the tap
//! (factorium#269): each `upgrade_every`, while no line move runs, beside
//! the ticks; the daemon swaps to what that links once it proves, and one
//! that fails the proof is a finding naming its version and why.

use serde_json::Value;

use factorium::Refusal;

use crate::fixture::{LOOK, NEEDS_NEWER, OPENS, STUCK, World, bounded, paused};

/// Ticks until the upgrade from the tap that a tick started ends: what that tick answered of it.
async fn upgraded(w: &World) -> Value {
    let begun = std::time::Instant::now();
    loop {
        if let Some(u) = w.tick().await.upgrade.filter(|u| u.get("upgraded").is_some()) {
            return u;
        }
        assert!(begun.elapsed() < STUCK, "the upgrade ends");
        tokio::time::sleep(LOOK).await;
    }
}

/// Ticks until one asks for a restart, or the bound passes: the restart.
async fn restart(w: &World) -> Option<String> {
    let begun = std::time::Instant::now();
    while begun.elapsed() < std::time::Duration::from_secs(5) {
        if let Some(r) = w.tick().await.restart {
            return Some(r);
        }
        tokio::time::sleep(LOOK).await;
    }
    None
}

fn upgrades(w: &World) -> usize {
    w.host.brewed().iter().filter(|b| *b == "upgrade factorium").count()
}

#[tokio::test]
async fn a_host_that_does_not_cut_factorium_upgrades_it_from_the_tap_and_swaps_once_proven() {
    let w = World::new();
    // The host's one checkout cuts its own formula (`web`), not factorium.
    w.checkout("web").await;
    let link = w.running_as(&w.app, "factorium");
    w.host.programs.brew.lock().unwrap().tap.insert("factorium".into(), "0.1.0".into());

    let u = upgraded(&w).await;
    assert_eq!(u["upgraded"], true, "{u}");
    assert_eq!(upgrades(&w), 1);
    assert_eq!(w.host.programs.brew.lock().unwrap().installed["factorium"], "0.1.0");
    assert_eq!(restart(&w).await, Some(link.to_string_lossy().into_owned()), "it swaps by the existing rule");
    assert_eq!(w.finding("daemon:upgrade").await, None);

    // Not again before `upgrade_every` (an hour) since that try; again once it passed.
    w.advance(59);
    assert_eq!(w.tick().await.upgrade, None, "not due");
    assert_eq!(upgrades(&w), 1);
    w.advance(1);
    upgraded(&w).await;
    assert_eq!(upgrades(&w), 2);
}

#[tokio::test]
async fn a_version_from_the_tap_that_fails_its_proof_leaves_the_old_one_running_and_is_a_finding() {
    let w = World::new();
    w.running_as(&w.app, "factorium");
    // The tap's binary needs a newer database than this host's.
    w.next_binary("factorium", NEEDS_NEWER);
    w.host.programs.brew.lock().unwrap().tap.insert("factorium".into(), "0.1.0".into());
    upgraded(&w).await;
    let begun = std::time::Instant::now();
    while w.finding("daemon:refused:0.1.0").await.is_none() {
        assert!(begun.elapsed() < STUCK, "the refusal is recorded");
        assert_eq!(w.tick().await.restart, None, "the old one runs on");
        tokio::time::sleep(LOOK).await;
    }
    let found = w.finding("daemon:refused:0.1.0").await.expect("the refusal is a finding");
    let what = found["what"].as_str().unwrap();
    assert!(what.contains("factorium 0.1.0") && what.contains("no such column: handed_back"), "{what}");

    // Linked back to the running binary's keg, which the upgrade kept: the
    // refusal stands, naming it, and no swap follows.
    let old = w.dir.join("brew/Cellar/factorium/0.0.9").canonicalize().unwrap();
    assert_eq!(w.dir.join("brew/opt/factorium").canonicalize().unwrap(), old);
    assert_eq!(w.dir.join("brew/bin/factorium").canonicalize().unwrap(), old.join("bin/factorium"));
    assert_eq!(w.tick().await.restart, None, "no swap to the binary that runs");
    let found = w.finding("daemon:refused:0.1.0").await.expect("the refusal stands");
    assert!(found["fix"].as_str().unwrap().contains("put back to factorium 0.0.9"), "{found}");

    // A newer version that proves is linked: the refusal ends.
    let keg = w.dir.join("brew/Cellar/factorium/0.2.0");
    crate::fixture::program(&keg.join("bin/factorium"), crate::fixture::OPENS);
    let opt = w.dir.join("brew/opt/factorium");
    std::fs::remove_file(&opt).unwrap();
    std::os::unix::fs::symlink(&keg, &opt).unwrap();
    restart(&w).await.expect("it swaps to the newer one");
    assert_eq!(w.finding("daemon:refused:0.1.0").await, None);
}

#[tokio::test]
async fn a_failed_upgrade_is_a_finding_until_one_works() {
    let w = World::new();
    w.running_as(&w.app, "factorium");
    // `brew update` takes, then the upgrade is refused (truefit's brew fault `upgrade-refused`).
    w.host.programs.fault("upgrade-refused", true);
    assert_eq!(upgraded(&w).await["upgraded"], false);
    let found = w.finding("daemon:upgrade").await.expect("a finding");
    assert!(found["what"].as_str().unwrap().contains("curl"), "{found}");
    w.host.programs.fault("upgrade-refused", false);
    assert_eq!(w.tick().await.upgrade, None, "not due yet");
    assert!(w.finding("daemon:upgrade").await.is_some(), "finding stands until a retry works");
    w.advance(60);
    assert_eq!(upgraded(&w).await["upgraded"], true);
    assert_eq!(w.finding("daemon:upgrade").await, None);
}

#[tokio::test]
async fn a_recorded_upgrade_failure_clears_when_a_checkout_cuts_the_daemons_formula() {
    let w = World::new();
    w.running_as(&w.app, "web");
    w.host.programs.fault("upgrade-refused", true);
    assert_eq!(upgraded(&w).await["upgraded"], false);
    assert!(w.finding("daemon:upgrade").await.is_some());
    let tries = || w.host.brewed().iter().filter(|b| *b == "upgrade web").count();
    assert_eq!(tries(), 1);

    // Adding a checkout whose base cuts `web` stops tap auto-upgrade and clears the stale finding.
    w.checkout("web").await;
    assert_eq!(w.tick().await.upgrade, None);
    assert_eq!(w.finding("daemon:upgrade").await, None);
    assert_eq!(tries(), 1, "no brew upgrade once a checkout cuts the formula");

    w.advance(61);
    assert_eq!(w.tick().await.upgrade, None);
    assert_eq!(tries(), 1);
}

#[tokio::test]
async fn a_recorded_upgrade_failure_clears_when_the_daemon_restarts_from_a_non_homebrew_binary() {
    let w = World::new();
    w.running_as(&w.app, "factorium");
    w.host.programs.fault("upgrade-refused", true);
    assert_eq!(upgraded(&w).await["upgraded"], false);
    assert!(w.finding("daemon:upgrade").await.is_some());
    assert_eq!(upgrades(&w), 1);

    // Restarting from a local binary outside Homebrew's Cellar makes `own_formula()` None.
    let local = w.dir.join("local/bin/factorium");
    crate::fixture::program(&local, OPENS);
    let restarted = w.run();
    restarted.runs_as(&local.canonicalize().unwrap());

    assert_eq!(restarted.tick().await.unwrap().upgrade, None);
    assert_eq!(w.finding("daemon:upgrade").await, None);
    assert_eq!(upgrades(&w), 1, "no brew upgrade from a non-Homebrew binary");
}

#[tokio::test]
async fn a_host_that_cuts_the_daemons_formula_installs_it_only_at_the_cut() {
    let w = World::new();
    // The `web` checkout's base declares the cut of formula `web`: the daemon's own.
    w.checkout("web").await;
    w.running_as(&w.app, "web");
    for _ in 0..3 {
        assert_eq!(w.tick().await.upgrade, None);
        w.advance(61);
    }
    assert!(!w.host.brewed().iter().any(|b| b.starts_with("upgrade")), "{:?}", w.host.brewed());
}

/// A restart falls due while the upgrade from the tap runs beside the ticks: as the upgrade's
/// kind is registered, a restart after a good tick waits until a tick recorded it; after a
/// failed tick it does not wait.
#[tokio::test]
async fn a_restart_due_while_the_upgrade_from_the_tap_runs_waits_until_a_tick_recorded_it() {
    let w = World::new();
    let link = w.running_as(&w.app, "factorium").to_string_lossy().into_owned();
    w.host.programs.brew.lock().unwrap().tap.insert("factorium".into(), "0.2.0".into());
    // The upgrade runs until the scenario lets it end, or drops its end while unwinding.
    let (hook, starts, end) = paused();
    w.host.programs.brew.lock().unwrap().during = Some(hook);
    let t = w.tick_alone().await;
    assert_eq!(t.upgrade.as_ref().map(|u| u["upgrading"].clone()), Some("factorium".into()), "{t:?}");
    bounded("the upgrade starting", starts).await.unwrap();
    assert_eq!(w.tick_alone().await.upgrade, None, "no second upgrade while the first runs");

    // A newer binary is linked by hand meanwhile: once proven, the restart after a failed tick is due.
    w.links_newer("factorium", OPENS);
    let failed = || w.app.after(&Err(Refusal::new("internal", "a failed tick")));
    bounded("the proof ending", async {
        while failed().is_none() {
            w.tick_alone().await;
            tokio::time::sleep(LOOK).await;
        }
    })
    .await;
    assert_eq!(failed(), Some(link.clone().into()), "after a failed tick the restart ends the upgrade");
    let t = w.tick_alone().await;
    assert_eq!((t.upgrade, t.restart), (None, None), "after a good tick it waits for the upgrade");

    end.send(()).unwrap();
    bounded("the upgrade ending", w.app.held_ended()).await;
    let t = w.tick_alone().await;
    assert_eq!(t.upgrade.as_ref().map(|u| u["upgraded"].clone()), Some(true.into()), "{t:?}");
    // What it linked is proven, as any link is, and swapped to.
    assert_eq!(restart(&w).await, Some(link), "due once the upgrade is recorded");
}

/// The installed binary taken while the daemon runs on it, keg and links, as
/// a `brew cleanup` another brew ran took them: the next tick
/// installs it again, on a host that cuts the daemon's formula too and before
/// `upgrade_every`, and the daemon runs on, swapping to nothing.
#[tokio::test]
async fn an_installed_binary_taken_while_the_daemon_runs_is_installed_again_the_next_tick() {
    let w = World::new();
    w.checkout("web").await;
    let link = w.running_as(&w.app, "web");
    w.host.programs.brew.lock().unwrap().tap.insert("web".into(), "0.0.9".into());
    assert_eq!(w.tick().await.upgrade, None, "a host that cuts it does not upgrade it");
    // What the tap's archive holds: the binary it runs.
    let archive = w.dir.join("archive/bin");
    std::fs::create_dir_all(&archive).unwrap();
    std::fs::copy(link.canonicalize().unwrap(), archive.join("factorium")).unwrap();
    w.host.programs.brew.lock().unwrap().fresh.insert("web".into(), archive);

    for gone in ["brew/Cellar/web", "brew/opt/web", "brew/bin/factorium"] {
        let gone = w.dir.join(gone);
        std::fs::remove_dir_all(&gone).or_else(|_| std::fs::remove_file(&gone)).unwrap();
    }
    w.host.programs.brew.lock().unwrap().installed.remove("web");
    let u = upgraded(&w).await;
    assert_eq!(u["upgraded"], true, "{u}");
    assert!(w.host.brewed().iter().any(|b| b == "install web"), "{:?}", w.host.brewed());
    assert!(link.is_file(), "{} is there again", link.display());
    assert!(w.dir.join("brew/bin/factorium").is_file(), "PATH finds it again");
    assert_eq!(w.tick().await.restart, None, "the version it runs: no swap");
    assert_eq!(w.tick().await.upgrade, None, "once there, nothing more");
}

fn brew_upgrades(w: &World, formula: &str) -> usize {
    let want = format!("upgrade {formula}");
    w.host.brewed().iter().filter(|b| *b == &want).count()
}

fn brew_updates(w: &World) -> usize {
    w.host.brewed().iter().filter(|b| *b == "update --quiet").count()
}

async fn checkout_cutting(w: &World, name: &str, formula: &str) {
    let dir = w.repo(name);
    let toml = format!("[gate]\nfast = \"true\"\n\n[cut]\nsteps = [\"true\"]\nformula = \"{formula}\"\n");
    w.commit(&dir, "factorium.toml", &toml);
    w.git(&dir, &["push", "-q", "origin", "main"]).unwrap();
    w.app.checkout_add(name, &dir, "main", "proving", None).await.unwrap();
}

#[tokio::test]
async fn a_host_cutting_neither_formula_upgrades_factorium_and_its_homebrew_backend_in_one_pass() {
    let w = World::new();
    w.checkout("web").await;
    w.running_as(&w.app, "factorium");
    {
        let mut brew = w.host.programs.brew.lock().unwrap();
        brew.installed.insert("factorium-rex".into(), "0.1.0".into());
        brew.tap.insert("factorium".into(), "0.1.0".into());
        brew.tap.insert("factorium-rex".into(), "0.2.0".into());
    }

    let first = w.tick_alone().await;
    let started = first.upgrade.expect("upgrade started");
    assert_eq!(started["upgrading"], "factorium", "{started}");
    assert_eq!(started["backend"], "factorium-rex", "{started}");

    let u = upgraded(&w).await;
    assert_eq!(u["upgraded"], true, "{u}");
    assert_eq!(brew_updates(&w), 1, "one brew update per pass");
    assert_eq!(brew_upgrades(&w, "factorium"), 1);
    assert_eq!(brew_upgrades(&w, "factorium-rex"), 1);
    {
        let brew = w.host.programs.brew.lock().unwrap();
        assert_eq!(brew.installed["factorium"], "0.1.0");
        assert_eq!(brew.installed["factorium-rex"], "0.2.0");
    }
    assert_eq!(w.finding("daemon:upgrade").await, None);

    w.advance(59);
    assert_eq!(w.tick().await.upgrade, None, "not due");
    w.advance(1);
    assert_eq!(upgraded(&w).await["upgraded"], true);
    assert_eq!(brew_updates(&w), 2);
    assert_eq!(brew_upgrades(&w, "factorium"), 2);
    assert_eq!(brew_upgrades(&w, "factorium-rex"), 2);
}

#[tokio::test]
async fn a_host_that_cuts_factorium_locally_still_upgrades_its_homebrew_backend_from_the_tap() {
    let w = World::new();
    checkout_cutting(&w, "factorium", "sunfmin/tap/factorium").await;
    w.running_as(&w.app, "factorium");
    {
        let mut brew = w.host.programs.brew.lock().unwrap();
        brew.installed.insert("factorium-rex".into(), "0.1.0".into());
        brew.tap.insert("factorium".into(), "0.1.0".into());
        brew.tap.insert("factorium-rex".into(), "0.2.0".into());
    }

    let first = w.tick_alone().await;
    let started = first.upgrade.expect("backend upgrade started");
    assert_eq!(started["upgrading"], "factorium-rex", "{started}");

    let u = upgraded(&w).await;
    assert_eq!(u["upgraded"], true, "{u}");
    assert_eq!(brew_updates(&w), 1);
    assert_eq!(brew_upgrades(&w, "factorium"), 0, "local cut owns factorium");
    assert_eq!(brew_upgrades(&w, "factorium-rex"), 1);
    {
        let brew = w.host.programs.brew.lock().unwrap();
        assert_eq!(brew.installed["factorium"], "0.0.9");
        assert_eq!(brew.installed["factorium-rex"], "0.2.0");
    }

    // Switching to another Homebrew-installed backend upgrades that one on the next cadence.
    w.app.settings_set_given(Some("backend"), Some("factorium-orca")).await.unwrap();
    {
        let mut brew = w.host.programs.brew.lock().unwrap();
        brew.installed.insert("factorium-orca".into(), "0.1.0".into());
        brew.tap.insert("factorium-orca".into(), "0.3.0".into());
    }
    w.advance(59);
    assert_eq!(w.tick().await.upgrade, None, "not due");
    w.advance(1);
    assert_eq!(upgraded(&w).await["upgraded"], true);
    assert_eq!(brew_upgrades(&w, "factorium"), 0);
    assert_eq!(brew_upgrades(&w, "factorium-orca"), 1);
    assert_eq!(w.host.programs.brew.lock().unwrap().installed["factorium-orca"], "0.3.0");
}

#[tokio::test]
async fn a_host_that_cuts_the_backend_locally_does_not_tap_upgrade_it() {
    let w = World::new();
    checkout_cutting(&w, "rex", "sunfmin/tap/factorium-rex").await;
    w.running_as(&w.app, "factorium");
    {
        let mut brew = w.host.programs.brew.lock().unwrap();
        brew.installed.insert("factorium-rex".into(), "0.1.0".into());
        brew.tap.insert("factorium".into(), "0.1.0".into());
        brew.tap.insert("factorium-rex".into(), "0.2.0".into());
    }

    let u = upgraded(&w).await;
    assert_eq!(u["upgraded"], true, "{u}");
    assert_eq!(brew_upgrades(&w, "factorium"), 1);
    assert_eq!(brew_upgrades(&w, "factorium-rex"), 0, "local cut owns factorium-rex");
    {
        let brew = w.host.programs.brew.lock().unwrap();
        assert_eq!(brew.installed["factorium"], "0.1.0");
        assert_eq!(brew.installed["factorium-rex"], "0.1.0");
    }

    // Cutting factorium locally as well leaves nothing for tap auto-upgrade.
    checkout_cutting(&w, "factorium", "sunfmin/tap/factorium").await;
    w.advance(60);
    assert_eq!(w.tick().await.upgrade, None);
    assert_eq!(brew_upgrades(&w, "factorium"), 1);
    assert_eq!(brew_upgrades(&w, "factorium-rex"), 0);
}

#[tokio::test]
async fn a_non_homebrew_backend_does_not_cause_upgrade_from_tap_to_fail() {
    let w = World::new();
    w.running_as(&w.app, "factorium");
    w.app.settings_set_given(Some("backend"), Some("/usr/local/bin/custom-backend")).await.unwrap();
    w.host.programs.brew.lock().unwrap().tap.insert("factorium".into(), "0.1.0".into());

    let u = upgraded(&w).await;
    assert_eq!(u["upgraded"], true, "{u}");
    assert!(u["failed"].is_null(), "{u}");
    assert_eq!(w.finding("daemon:upgrade").await, None);
    assert_eq!(w.host.programs.brew.lock().unwrap().installed["factorium"], "0.1.0");
    assert!(
        !w.host
            .brewed()
            .iter()
            .any(|b| b.contains("custom-backend") && (b.starts_with("upgrade") || b.starts_with("install"))),
        "{:?}",
        w.host.brewed()
    );

    // Cutting factorium locally with a non-Homebrew backend does nothing and records no failure.
    checkout_cutting(&w, "factorium", "sunfmin/tap/factorium").await;
    w.advance(60);
    assert_eq!(w.tick().await.upgrade, None);
    assert_eq!(w.finding("daemon:upgrade").await, None);
}
