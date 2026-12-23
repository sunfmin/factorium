//! A role checked before a worker starts with it (factorium#277): what
//! `rolesmith doctor --project <role>` says the role needs of this host is
//! there, a program it lacks installed first; what is still lacking holds
//! the role's issues and is handed to the watch as a doctor finding. The
//! check runs beside the ticks, never in one: a start reads
//! the verdict of the last, and a role not checked yet holds its issues.

use factorium::host::Host;
use factorium_domain::daemon::{Lack, Lacking};
use factorium_domain::issue::On;
use serde_json::json;

use crate::fixture::{World, bounded, paused};

/// A role directory under the world's home; with `record`, one rolesmith
/// checks (it holds `rolesmith.toml`).
fn role(w: &World, name: &str, record: bool) -> String {
    let dir = w.host.home().join("roles").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    if record {
        std::fs::write(dir.join("rolesmith.toml"), "[[role]]\nname = \"coder\"\n").unwrap();
    }
    dir.to_string_lossy().into_owned()
}

/// The rolesmith commands run, oldest first, from the `n`th program run on.
fn rolesmith_ran(w: &World, n: usize) -> Vec<String> {
    let ran = w.host.ran.lock().unwrap();
    ran[n..].iter().filter_map(|r| r.strip_prefix("rolesmith ")).map(String::from).collect()
}

fn ran_so_far(w: &World) -> usize {
    w.host.ran.lock().unwrap().len()
}

fn started(t: &factorium::Tick) -> Option<serde_json::Value> {
    t.started.as_ref().map(|s| s["issue"].clone())
}

/// A tick, and the role checks it started beside it run to their end: the next tick reads them.
async fn tick_checking(w: &World) -> factorium::Tick {
    let t = w.tick().await;
    bounded("the role checks beside the ticks ending", w.app.beside_ended()).await;
    t
}

#[tokio::test]
async fn a_role_with_all_it_needs_or_no_record_starts_and_one_lacking_a_program_starts_once_it_is_installed() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    let on = |r: &str| On { role: Some(r.into()), account: None, model: None };

    // No rolesmith.toml: nothing is checked, and it starts.
    let plain = role(&w, "plain", false);
    w.app.issue_add_on("web", "Plain", "body", None, &[], on(&plain)).await.unwrap();
    let n = ran_so_far(&w);
    assert_eq!(started(&w.tick().await), Some(json!("web#1")));
    assert_eq!(rolesmith_ran(&w, n), Vec::<String>::new(), "a role with no record needs nothing");

    // All there: not checked yet, it waits a tick, checked beside it; the next tick starts it.
    let ready = role(&w, "ready", true);
    w.app.issue_add_on("web", "Ready", "body", None, &[], on(&ready)).await.unwrap();
    let n = ran_so_far(&w);
    assert_eq!(started(&tick_checking(&w).await), None, "a role not checked yet holds its issues");
    assert_eq!(rolesmith_ran(&w, n), [format!("doctor --project {ready} --json")]);
    assert_eq!(started(&w.tick().await), Some(json!("web#2")));

    // Checked and unchanged since, its next issue starts at once, nothing run.
    w.app.issue_add_on("web", "Ready again", "body", None, &[], on(&ready)).await.unwrap();
    let n = ran_so_far(&w);
    assert_eq!(started(&tick_checking(&w).await), Some(json!("web#3")));
    assert_eq!(rolesmith_ran(&w, n), Vec::<String>::new(), "a kept verdict is read, not checked again");

    // 15 min on, it still starts at once, checked again beside the tick.
    w.advance(15);
    w.app.issue_add_on("web", "Ready later", "body", None, &[], on(&ready)).await.unwrap();
    let n = ran_so_far(&w);
    assert_eq!(
        started(&tick_checking(&w).await),
        Some(json!("web#4")),
        "a ready role starts while it is checked again"
    );
    assert_eq!(rolesmith_ran(&w, n), [format!("doctor --project {ready} --json")]);

    // A program it lacks that rolesmith can install: installed, checked again, and it starts.
    let ios = role(&w, "ios", true);
    w.host.programs.rolesmith.lock().unwrap().lacks_program(&ios, "metal");
    w.app.issue_add_on("web", "Metal", "body", None, &[], on(&ios)).await.unwrap();
    let n = ran_so_far(&w);
    assert_eq!(started(&tick_checking(&w).await), None);
    let doctor = format!("doctor --project {ios} --json");
    assert_eq!(rolesmith_ran(&w, n), [doctor.clone(), format!("tool install --project {ios} --json"), doctor]);
    assert_eq!(started(&w.tick().await), Some(json!("web#5")));
    assert_eq!(w.finding(&format!("role:{ios}")).await, None, "nothing is lacking");
}

#[tokio::test]
async fn no_rolesmith_runs_within_a_tick_and_a_role_is_checked_again_once_its_record_changes() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    let ready = role(&w, "ready", true);
    let on = || On { role: Some(ready.clone()), account: None, model: None };
    w.app.issue_add_on("web", "One", "body", None, &[], on()).await.unwrap();

    // rolesmith held, as on a loaded host: the ticks go on past it, the issue waiting.
    let (hook, starts, end) = paused();
    w.host.programs.rolesmith.lock().unwrap().during = Some(hook);
    assert_eq!(started(&bounded("a tick, rolesmith held", w.tick_alone()).await), None);
    bounded("the role's check beside the tick", starts).await.unwrap();
    assert_eq!(started(&bounded("a tick, rolesmith still held", w.tick_alone()).await), None);
    end.send(()).unwrap();
    bounded("the role's check ending", w.app.beside_ended()).await;
    assert_eq!(started(&w.tick().await), Some(json!("web#1")));

    // Its record changed: checked again before its next issue starts.
    std::fs::write(std::path::Path::new(&ready).join("rolesmith.toml"), "[[role]]\nname = \"rust\"\n").unwrap();
    w.app.issue_add_on("web", "Two", "body", None, &[], on()).await.unwrap();
    let n = ran_so_far(&w);
    assert_eq!(started(&tick_checking(&w).await), None, "a changed record holds it for a check");
    assert_eq!(rolesmith_ran(&w, n), [format!("doctor --project {ready} --json")]);
    assert_eq!(started(&w.tick().await), Some(json!("web#2")));
}

#[tokio::test]
async fn a_role_lacking_what_cannot_be_installed_holds_its_issues_and_is_the_watchs_checked_once_a_tick() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    // The checkout's default role, which its first two issues play.
    let ios = role(&w, "ios", true);
    w.app.checkout_edit("web", Some(Some(&ios)), None).await.unwrap();
    {
        let mut rolesmith = w.host.programs.rolesmith.lock().unwrap();
        rolesmith.lacks_program(&ios, "swift");
        rolesmith.lacks_program(&ios, "metal");
        rolesmith.lacks_entry(&ios, "apple-id");
        // The install gives swift, then metal's script fails.
        rolesmith.fault("install-refused", true);
    }
    w.app.issue_add("web", "One", "body", false, &[]).await.unwrap();
    w.app.issue_add("web", "Two", "body", false, &[]).await.unwrap();
    let plain = role(&w, "plain", false);
    let on = On { role: Some(plain), account: None, model: None };
    w.app.issue_add_on("web", "Three", "body", None, &[], on).await.unwrap();

    // Its two issues wait, the role checked once beside the tick; the issue behind them starts.
    let n = ran_so_far(&w);
    assert_eq!(started(&tick_checking(&w).await), Some(json!("web#3")), "a role's lack holds only its own issues");
    let doctor = format!("doctor --project {ios} --json");
    let install = format!("tool install --project {ios} --json");
    assert_eq!(rolesmith_ran(&w, n), [doctor.clone(), install, doctor.clone()], "once a tick, not once an issue");

    // The next tick hands the watch what it lacks, each with rolesmith's fix, and checks again.
    let n = ran_so_far(&w);
    assert_eq!(started(&tick_checking(&w).await), None);
    let found = w.finding(&format!("role:{ios}")).await.expect("a finding for the watch");
    let what = found["what"].as_str().unwrap();
    assert!(what.contains("program `metal`") && what.contains("entry `apple-id` (no optokens Secret)"), "{what}");
    assert!(!what.contains("swift"), "what the refused install gave is not lacking: {what}");
    assert!(what.contains("`rolesmith tool install` failed: tool metal: its script exits 1"), "{what}");
    let fix = found["fix"].as_str().unwrap();
    assert!(fix.contains(&format!("`rolesmith tool install --project {ios}`")), "{fix}");
    assert!(fix.contains("`optokens put apple-id --fields TOKEN`"), "{fix}");
    // The same lack is not installed again, tick by tick; the finding stands.
    assert_eq!(rolesmith_ran(&w, n), std::slice::from_ref(&doctor));
    assert_eq!(started(&tick_checking(&w).await), None);
    let again = w.finding(&format!("role:{ios}")).await.expect("it stands");
    assert!(again["what"].as_str().unwrap().contains("`rolesmith tool install` failed"), "{again}");

    // The program installed by hand, only the entry lacking: the check after says so, and the
    // failed install no longer stands.
    w.host.programs.rolesmith.lock().unwrap().lacks.get_mut(&ios).unwrap().retain(|l| l["kind"] == "entry");
    let n = ran_so_far(&w);
    assert_eq!(started(&tick_checking(&w).await), None);
    assert_eq!(started(&tick_checking(&w).await), None, "an entry still lacking holds it");
    assert!(rolesmith_ran(&w, n).iter().all(|r| r == &doctor), "an entry is never installed");
    let entry = w.finding(&format!("role:{ios}")).await.expect("it stands");
    let what = entry["what"].as_str().unwrap();
    assert!(what.contains("entry `apple-id`") && !what.contains("metal") && !what.contains("failed"), "{what}");

    // Once all is there, the tick after the check that found it starts its oldest issue, and the
    // finding goes.
    w.host.programs.rolesmith.lock().unwrap().lacks.clear();
    assert_eq!(started(&tick_checking(&w).await), None);
    assert_eq!(started(&w.tick().await), Some(json!("web#1")));
    assert_eq!(w.finding(&format!("role:{ios}")).await, None);
}

#[test]
fn only_a_program_is_installed_and_never_twice_for_the_same_lack() {
    let program = Lack { kind: "program".into(), name: "metal".into(), ..Lack::default() };
    let entry = Lack { kind: "entry".into(), name: "apple".into(), ..Lack::default() };
    let entries = Lacking { lacks: vec![entry.clone()], failed: None };
    assert!(!entries.to_install(None), "an entry is never installed");
    let both = Lacking { lacks: vec![program.clone(), entry], failed: None };
    assert!(both.to_install(None));
    assert!(both.to_install(Some(&entries)), "a lack an install did not see yet");
    assert!(!both.to_install(Some(&both)), "an install already left it so");
}

#[tokio::test]
async fn an_install_that_gives_the_program_leaves_only_the_entry_lacking_and_no_failure() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    let ios = role(&w, "ios", true);
    {
        let mut rolesmith = w.host.programs.rolesmith.lock().unwrap();
        rolesmith.lacks_program(&ios, "metal");
        rolesmith.lacks_entry(&ios, "apple-id");
    }
    let on = On { role: Some(ios.clone()), account: None, model: None };
    w.app.issue_add_on("web", "One", "body", None, &[], on).await.unwrap();
    assert_eq!(started(&tick_checking(&w).await), None);
    assert_eq!(started(&tick_checking(&w).await), None, "the entry still lacking holds it");
    let found = w.finding(&format!("role:{ios}")).await.expect("a finding for the watch");
    let what = found["what"].as_str().unwrap();
    assert!(what.ends_with("so no worker starts with it: entry `apple-id` (no optokens Secret)"), "{what}");
}

/// When rolesmith cannot even list what is missing, the watch still sees
/// why the worker could not start.
#[tokio::test]
async fn a_role_check_that_exits_without_json_reports_its_error_or_its_silence() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    let dir = role(&w, "ios", true);
    let on = On { role: Some(dir.clone()), account: None, model: None };
    w.app.issue_add_on("web", "One", "body", None, &[], on).await.unwrap();
    let finding = format!("role:{dir}");
    for (err, why) in [
        ("rolesmith: No such file or directory\n", "rolesmith: No such file or directory"),
        (" ", "rolesmith: it failed and said nothing"),
    ] {
        w.host.programs.rolesmith.lock().unwrap().doctor_error = Some(err.into());
        assert_eq!(started(&tick_checking(&w).await), None);
        assert_eq!(started(&tick_checking(&w).await), None);
        let found = w.finding(&finding).await.unwrap();
        assert!(found["what"].as_str().unwrap().ends_with(why), "{found}");
    }
}

/// A role checked as Homebrew has rolesmith unlinked is checked again once the install ends.
#[tokio::test]
async fn a_role_checked_as_brew_installs_rolesmith_is_checked_again_and_lacks_nothing() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    let dir = role(&w, "ios", true);
    let on = On { role: Some(dir.clone()), account: None, model: None };
    w.app.issue_add_on("web", "One", "body", None, &[], on).await.unwrap();
    w.installed_at_the_first_wait("rolesmith");
    let n = ran_so_far(&w);
    assert_eq!(started(&tick_checking(&w).await), None);
    assert_eq!(rolesmith_ran(&w, n), vec![format!("doctor --project {dir} --json"); 2]);
    // The install changed what PATH holds: checked once more, then it starts.
    assert_eq!(started(&tick_checking(&w).await), None);
    assert_eq!(started(&w.tick().await), Some(json!("web#1")));
    assert_eq!(w.recorded("RoleChecked"), 0, "no lack was recorded");
}
