//! An issue that names the role its worker plays and the account it starts
//! on (factorium#165): its worker starts with that role's rules and skills
//! beside factorium's, on that account whatever the kit's order; and
//! `issue show` answers what the issue took, its time and its tokens.

use factorium::host::Host;
use factorium_domain::issue::On;
use factorium_harness::{Harness, RULES, SKILLS};
use serde_json::json;

use crate::fixture::{CLAUDE, OPENS, World, id, refused, worker, write_session_in};
use crate::watch::NEXT_CENTURY;

/// A claude-code account `name` stablehand keeps, logged in by a token.
fn account(w: &World, name: &str) {
    w.host.stablehand.lock().unwrap().portable(name, "claude-code", &format!("sk-{name}"));
}

#[tokio::test]
async fn an_issue_s_worker_starts_as_its_role_on_its_account_and_its_time_and_tokens_are_read_back() {
    let w = World::new();
    w.checkout("web").await;
    // pi first: a worker of an issue naming no account would start on it.
    w.kit_of(&["pi=pi", CLAUDE]).await;
    account(&w, "a");
    account(&w, "guild");
    // Pinned to the account's harness, the checkout starts it.
    w.app.kit_pin("web", Some("claude-code")).await.unwrap();
    let role = w.host.home().join("lore/roles/reviewer");
    std::fs::create_dir_all(role.join(SKILLS).join("review")).unwrap();
    std::fs::write(role.join(RULES), "You are the reviewer.\n").unwrap();
    std::fs::write(role.join(SKILLS).join("review/SKILL.md"), "Review the diff.\n").unwrap();
    let role_text = role.to_string_lossy().into_owned();

    // A role not named by an absolute directory, or an account not here, is refused.
    let on = |role: &str, account: &str| On { role: Some(role.into()), account: Some(account.into()), model: None };
    refused(w.app.issue_add_on("web", "t", "body", None, &[], on("lore/roles/reviewer", "guild")).await, "no_role");
    refused(w.app.issue_add_on("web", "t", "body", None, &[], on(&role_text, "nobody")).await, "no_account");

    let shown = w.app.issue_add_on("web", "Review it", "body", None, &[], on(&role_text, "guild")).await.unwrap();
    assert_eq!((shown["role"].clone(), shown["account"].clone()), (json!(role_text), json!("guild")));
    assert_eq!(shown["spent"], json!({ "ms": 0, "tokens": null, "attempts": [] }), "nothing taken yet");
    w.tick().await;
    let wk = worker(&w.app).await;
    assert_eq!((wk["harness"].clone(), wk["account"].clone()), (json!("claude-code"), json!("guild")), "{wk}");

    // It starts in a directory of its own, with factorium's rules and its role's, and its role's skills.
    let start = w.data().root().join("role/issues/web-1-1");
    let line = w.terminal(wk["terminal"].as_str().unwrap()).line;
    assert!(line.contains(&format!("cd '{}'", start.display())), "{line}");
    let rules = std::fs::read_to_string(start.join(RULES)).unwrap();
    assert!(rules.contains("You are a factorium worker") && rules.contains("You are the reviewer."), "{rules}");
    assert_eq!(std::fs::read_to_string(start.join(SKILLS).join("review/SKILL.md")).unwrap(), "Review the diff.\n");
    let held: Vec<_> = std::fs::read_dir(&role).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(held.len(), 2, "the role's directory is read, never written: {held:?}");

    // Live, its time runs to now and its tokens are what its session files say.
    let brief = w.data().brief("web-1-1").to_string_lossy().into_owned();
    let at = (w.app_now() / 1000) as u64;
    write_session_in(&w, Harness::ClaudeCode, Some("guild"), &start.to_string_lossy(), &brief, false, at);
    w.advance(30);
    let spent = w.app.issue_show("web", 1).await.unwrap()["spent"].clone();
    assert_eq!((spent["ms"].clone(), spent["tokens"].clone()), (json!(1_800_000), json!({ "in": 15, "out": 11 })));
    assert_eq!(spent["attempts"][0]["ended"], false, "{spent}");

    let tree = crate::fixture::worktree(&wk);
    w.commit(&tree, "review.txt", "ok\n");
    w.app.worker_done(id(&wk), None).await.unwrap();
    w.advance(5);
    assert_eq!(w.tick().await.landed[0]["landed"], "web#1");
    // Ended, what it spent was kept as it ended: its harness may clear its session files.
    std::fs::remove_dir_all(w.host.home().join(".claude/projects")).unwrap();
    let issue = w.app.issue_show("web", 1).await.unwrap();
    assert_eq!(issue["status"], "closed");
    let spent = &issue["spent"];
    assert_eq!((spent["ms"].clone(), spent["tokens"].clone()), (json!(2_100_000), json!({ "in": 15, "out": 11 })));
    let first = &spent["attempts"][0];
    assert_eq!((first["ended"].clone(), first["account"].clone()), (json!(true), json!("guild")), "{spent}");

    // An issue naming no role starts in the worker's own directory, on the kit's first.
    w.app.kit_pin("web", None).await.unwrap();
    w.app.issue_add("web", "Plain", "body", false, &[]).await.unwrap();
    w.tick().await;
    let plain = w.worker_on("web", 2).await;
    assert_eq!((plain["harness"].clone(), plain["account"].clone()), (json!("pi"), json!("pi")), "{plain}");
    let line = w.terminal(plain["terminal"].as_str().unwrap()).line;
    assert!(!line.contains("role/issues"), "{line}");
}

#[tokio::test]
async fn an_issue_whose_account_is_used_up_waits_behind_those_that_can_start() {
    let w = World::new();
    w.checkout("web").await;
    w.kit_of(&["codex=codex", CLAUDE]).await;
    let night = w.host.home().join("logins/night");
    std::fs::create_dir_all(&night).unwrap();
    // night is the one codex account: a pick of codex that answers another
    // does not say whether night can take a session.
    w.host.stablehand.lock().unwrap().accounts.remove("codex");
    w.host.stablehand.lock().unwrap().bound("night", "codex", &crate::accounts::this_machine(), &night);
    account(&w, "guild");
    let on_night = On { role: None, account: Some("night".into()), model: None };
    w.app.issue_add_on("web", "On the night account", "body", None, &[], on_night).await.unwrap();
    w.tick().await;
    let wk = worker(&w.app).await;
    assert_eq!((wk["harness"].clone(), wk["account"].clone()), (json!("codex"), json!("night")));
    w.set_screen(
        wk["terminal"].as_str().unwrap(),
        &["■ You've hit your usage limit reached.", "Increase your limits to continue using Codex."],
    );
    // Its issue is ready again, and alone it holds admission, saying why.
    let t = w.tick().await;
    assert_eq!(t.seen[0]["ended"], "quota");
    assert_eq!(
        w.host.stablehand.lock().unwrap().limits.get("night"),
        Some(&None),
        "stablehand was told, with no reset"
    );
    assert!(t.held.as_deref().unwrap().contains("account night takes no session now"), "{t:?}");

    // A role with no skills, and no account: it starts, ahead of the waiting one.
    let role = w.host.home().join("roles/plain");
    std::fs::create_dir_all(&role).unwrap();
    let on_role = On { role: Some(role.to_string_lossy().into_owned()), account: None, model: None };
    let shown = w.app.issue_add_on("web", "A role alone", "body", None, &[], on_role).await.unwrap();
    assert_eq!((shown["role"].clone(), shown["account"].clone()), (json!(role.to_string_lossy()), json!(null)));
    let t = w.tick().await;
    assert_eq!(t.started.as_ref().map(|s| s["issue"].clone()), Some(json!("web#2")), "{t:?}");
    assert_eq!(w.worker_on("web", 2).await["account"], "claude-code", "stablehand's pick: night is used up");
    let skills = w.data().root().join("role/issues/web-2-1").join(SKILLS);
    assert!(skills.is_dir() && std::fs::read_dir(&skills).unwrap().count() == 0, "no skills of its own");

    // Read again, night takes a session: its issue starts on it.
    w.host.stablehand.lock().unwrap().read("night");
    let t = w.tick().await;
    assert_eq!(t.started.as_ref().map(|s| s["issue"].clone()), Some(json!("web#1")), "{t:?}");
    assert_eq!(w.worker_on("web", 1).await["account"], "night");

    // An account of another engine than the checkout's pin waits, saying so.
    w.app.kit_pin("web", Some("claude-code")).await.unwrap();
    let on_night = On { role: None, account: Some("night".into()), model: None };
    w.app.issue_add_on("web", "On night again", "body", None, &[], on_night).await.unwrap();
    let t = w.tick().await;
    assert!(
        t.held.as_deref().unwrap().contains("account night is of codex, and web is pinned to claude-code"),
        "{t:?}"
    );
}

/// A role directory under the world's home, with rules `rules` and skill `skill`.
fn role_at(w: &World, name: &str, rules: &str, skill: &str) -> String {
    let role = w.host.home().join("roles").join(name);
    std::fs::create_dir_all(role.join(SKILLS).join(skill)).unwrap();
    std::fs::write(role.join(RULES), rules).unwrap();
    std::fs::write(role.join(SKILLS).join(skill).join("SKILL.md"), format!("{skill}\n")).unwrap();
    role.to_string_lossy().into_owned()
}

#[tokio::test]
async fn an_issue_filed_with_no_role_is_edited_to_name_one_and_its_next_worker_starts_as_it() {
    let w = World::new();
    w.checkout("web").await;
    w.kit_of(&[CLAUDE]).await;
    w.app.issue_add("web", "Build the app", "body", false, &[]).await.unwrap();
    let role = role_at(&w, "ios", "You are the ios-app-coder.\n", "xcode");

    let shown = w.app.issue_name_role("web", 1, Some(&role)).await.unwrap();
    assert_eq!(shown["role"], json!(role), "issue show answers the role as edited");
    let said = shown["comments"][0].clone();
    assert_eq!(said["by"], "factorium");
    assert!(said["text"].as_str().unwrap().contains(&format!("from no role to `{role}`")), "{said}");

    w.tick().await;
    let start = w.data().root().join("role/issues/web-1-1");
    let rules = std::fs::read_to_string(start.join(RULES)).unwrap();
    assert!(rules.ends_with("You are the ios-app-coder.\n"), "{rules}");
    assert_eq!(std::fs::read_to_string(start.join(SKILLS).join("xcode/SKILL.md")).unwrap(), "xcode\n");
    let brief = std::fs::read_to_string(w.data().brief("web-1-1")).unwrap();
    assert!(brief.contains("changed this issue's role from no role"), "its brief carries why: {brief}");
}

#[tokio::test]
async fn a_live_worker_keeps_the_role_it_started_with_and_the_next_attempt_takes_the_edited_one() {
    let w = World::new();
    w.checkout("web").await;
    w.kit_of(&[CLAUDE]).await;
    let first = role_at(&w, "first", "You are the first.\n", "one");
    let on = On { role: Some(first.clone()), account: None, model: None };
    w.app.issue_add_on("web", "t", "body", None, &[], on).await.unwrap();
    w.tick().await;
    let wk = w.worker_on("web", 1).await;
    let start = w.data().root().join("role/issues/web-1-1");
    let rules_before = std::fs::read_to_string(start.join(RULES)).unwrap();

    let second = role_at(&w, "second", "You are the second.\n", "two");
    w.app.issue_name_role("web", 1, Some(&second)).await.unwrap();
    w.tick().await;
    assert_eq!(w.worker_on("web", 1).await["id"], wk["id"], "the edit restarts no one");
    assert_eq!(std::fs::read_to_string(start.join(RULES)).unwrap(), rules_before);
    assert!(start.join(SKILLS).join("one/SKILL.md").is_file(), "its start directory is as it was");

    // The attempt that starts after the edit starts with the new role.
    w.app.issue_wait_for_human("web", 1, "again").await.unwrap();
    w.app.issue_ready("web", 1).await.unwrap();
    w.tick().await;
    let next = w.data().root().join("role/issues/web-1-2");
    assert!(std::fs::read_to_string(next.join(RULES)).unwrap().ends_with("You are the second.\n"));
    assert!(next.join(SKILLS).join("two/SKILL.md").is_file());
}

#[tokio::test]
async fn no_role_takes_the_role_away_and_a_missing_or_relative_dir_is_refused_as_at_add() {
    let w = World::new();
    w.checkout("web").await;
    w.kit_of(&[CLAUDE]).await;
    let role = role_at(&w, "r", "You are r.\n", "s");
    w.app
        .issue_add_on("web", "t", "body", None, &[], On { role: Some(role.clone()), account: None, model: None })
        .await
        .unwrap();

    refused(w.app.issue_name_role("web", 1, Some("roles/r")).await, "no_role");
    let missing = w.host.home().join("roles/none").to_string_lossy().into_owned();
    refused(w.app.issue_name_role("web", 1, Some(&missing)).await, "no_role");
    let shown = w.app.issue_show("web", 1).await.unwrap();
    assert_eq!(
        (shown["role"].clone(), shown["comments"].clone()),
        (json!(role), json!([])),
        "a refusal changes nothing"
    );

    let shown = w.app.issue_name_role("web", 1, None).await.unwrap();
    assert_eq!(shown["role"], json!(null));
    assert!(shown["comments"][0]["text"].as_str().unwrap().contains(&format!("from `{role}` to no role")));
    w.tick().await;
    let line = w.terminal(w.worker_on("web", 1).await["terminal"].as_str().unwrap()).line;
    assert!(!line.contains("role/issues"), "it starts in the worker's own directory: {line}");
}

/// A checkout named `name` on the list, whose default role is `role`.
async fn checkout_as(w: &World, name: &str, role: &str) {
    let path = w.repo(name);
    w.app.checkout_add(name, &path, "main", "proving", Some(role)).await.unwrap();
}

#[tokio::test]
async fn a_checkout_s_default_role_is_the_role_of_a_worker_whose_issue_names_none() {
    let w = World::new();
    w.kit_of(&[CLAUDE]).await;
    let ios = role_at(&w, "ios", "You are the ios-app-coder.\n", "xcode");
    checkout_as(&w, "web", &ios).await;
    assert_eq!(w.app.checkout_list().await.unwrap()[0]["role"], json!(ios), "checkout list answers it");
    w.app.issue_add("web", "Build the app", "body", false, &[]).await.unwrap();
    let shown = w.app.issue_show("web", 1).await.unwrap();
    assert_eq!((shown["role"].clone(), shown["role_from"].clone()), (json!(ios), json!("checkout")), "{shown}");

    w.tick().await;
    let start = w.data().root().join("role/issues/web-1-1");
    assert!(std::fs::read_to_string(start.join(RULES)).unwrap().ends_with("You are the ios-app-coder.\n"));
    assert_eq!(std::fs::read_to_string(start.join(SKILLS).join("xcode/SKILL.md")).unwrap(), "xcode\n");
}

#[tokio::test]
async fn an_issue_s_own_role_wins_over_its_checkout_s_default() {
    let w = World::new();
    w.kit_of(&[CLAUDE]).await;
    let ios = role_at(&w, "ios", "You are the ios-app-coder.\n", "xcode");
    let docs = role_at(&w, "docs", "You are the writer.\n", "prose");
    checkout_as(&w, "web", &ios).await;
    w.app
        .issue_add_on(
            "web",
            "Write it up",
            "body",
            None,
            &[],
            On { role: Some(docs.clone()), account: None, model: None },
        )
        .await
        .unwrap();
    let shown = w.app.issue_show("web", 1).await.unwrap();
    assert_eq!((shown["role"].clone(), shown["role_from"].clone()), (json!(docs), json!("issue")), "{shown}");

    w.tick().await;
    let start = w.data().root().join("role/issues/web-1-1");
    assert!(std::fs::read_to_string(start.join(RULES)).unwrap().ends_with("You are the writer.\n"));
    assert!(start.join(SKILLS).join("prose/SKILL.md").is_file());
    assert!(!start.join(SKILLS).join("xcode").exists(), "the default's skills are not linked");
}

#[tokio::test]
async fn checkout_edit_names_or_clears_the_default_and_a_worker_then_starts_with_factorium_s_rules_alone() {
    let w = World::new();
    w.checkout("web").await;
    w.kit_of(&[CLAUDE]).await;
    let ios = role_at(&w, "ios", "You are the ios-app-coder.\n", "xcode");
    refused(w.app.checkout_name_role("web", Some("roles/ios")).await, "no_role");
    refused(w.app.checkout_name_role("nowhere", Some(&ios)).await, "not_listed");
    assert_eq!(w.app.checkout_name_role("web", Some(&ios)).await.unwrap()["role"], json!(ios));
    assert_eq!(w.app.checkout_name_role("web", None).await.unwrap()["role"], json!(null));
    assert_eq!(w.app.checkout_list().await.unwrap()[0]["role"], json!(null));

    w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
    let shown = w.app.issue_show("web", 1).await.unwrap();
    assert_eq!((shown["role"].clone(), shown["role_from"].clone()), (json!(null), json!(null)), "{shown}");
    w.tick().await;
    let line = w.terminal(w.worker_on("web", 1).await["terminal"].as_str().unwrap()).line;
    assert!(!line.contains("role/issues"), "it starts in the worker's own directory: {line}");
}

#[tokio::test]
async fn each_attempt_answers_the_role_it_started_with_and_a_hash_of_what_that_role_gave_it() {
    let w = World::new();
    w.kit_of(&[CLAUDE]).await;
    // Under a home of its own the role's path differs between runs: its hash does not.
    let ios = role_at(&w, "ios", "You are the ios-app-coder.\n", "xcode");
    checkout_as(&w, "web", &ios).await;
    w.app.issue_add("web", "Build the app", "body", false, &[]).await.unwrap();
    w.tick().await;

    // A skill file of the role changes during the first attempt: the second starts with it.
    std::fs::write(w.host.home().join("roles/ios").join(SKILLS).join("xcode/SKILL.md"), "xcode 2\n").unwrap();
    w.app.issue_wait_for_human("web", 1, "again").await.unwrap();
    w.app.issue_ready("web", 1).await.unwrap();
    w.tick().await;

    let spent = w.app.issue_show("web", 1).await.unwrap()["spent"].clone();
    let (one, two) = (&spent["attempts"][0], &spent["attempts"][1]);
    let role = json!({ "dir": ios, "from": "checkout" });
    assert_eq!((one["role"].clone(), two["role"].clone()), (role.clone(), role), "{spent}");
    // The same content hashes the same from one build to the next: FNV-1a of the rules, then each
    // skill file's path and bytes, each led by its length as 8 little-endian bytes.
    assert_eq!(one["role_hash"], json!("2b87fcb63ebf6484"), "{spent}");
    assert_ne!(one["role_hash"], two["role_hash"], "{spent}");
}

#[tokio::test]
async fn an_attempt_with_no_role_answers_null_for_its_role_and_hash() {
    let w = World::new();
    w.checkout("web").await;
    w.kit_of(&[CLAUDE]).await;
    w.app.issue_add("web", "Plain", "body", false, &[]).await.unwrap();
    w.tick().await;
    let spent = w.app.issue_show("web", 1).await.unwrap()["spent"].clone();
    let one = &spent["attempts"][0];
    assert_eq!((one["role"].clone(), one["role_hash"].clone()), (json!(null), json!(null)), "{spent}");
    assert!(one.as_object().unwrap().contains_key("role_hash"), "{spent}");
    // Factorium's own worker rules are no role: changed, nothing is told.
    std::fs::write(w.data().root().join("role/worker").join(RULES), "changed\n").unwrap();
    assert_eq!(w.tick().await.roles, Vec::<serde_json::Value>::new());
    assert_eq!(role_words(&w).await, Vec::<String>::new());
}

/// What was typed at the session of the worker on `web#1` that says its role changed.
async fn role_words(w: &World) -> Vec<String> {
    let t = w.terminal(w.worker_on("web", 1).await["terminal"].as_str().unwrap());
    t.sent.into_iter().filter(|s| s.contains("your role changed")).collect()
}

#[tokio::test]
async fn a_worker_whose_role_changes_under_it_is_told_once_which_files_changed() {
    let w = World::new();
    w.kit_of(&[CLAUDE]).await;
    let ios = role_at(&w, "ios", "You are the ios-app-coder.\n", "xcode");
    checkout_as(&w, "web", &ios).await;
    w.app.issue_add("web", "Build the app", "body", false, &[]).await.unwrap();
    w.tick().await;
    assert_eq!(w.tick().await.roles, Vec::<serde_json::Value>::new(), "an unchanged role is told nothing");
    assert_eq!(role_words(&w).await, Vec::<String>::new());

    // A skill file changes and one is added: the next tick passes one line naming both.
    let skills = w.host.home().join("roles/ios").join(SKILLS);
    std::fs::write(skills.join("xcode/SKILL.md"), "xcode 2\n").unwrap();
    std::fs::create_dir_all(skills.join("device")).unwrap();
    std::fs::write(skills.join("device/SKILL.md"), "run on the device\n").unwrap();
    let told = w.tick().await.roles;
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0]["changed"], json!([".claude/skills/device/SKILL.md", ".claude/skills/xcode/SKILL.md"]));
    let words = role_words(&w).await;
    assert_eq!(words.len(), 1, "{words:?}");
    let line = &words[0];
    assert!(line.starts_with("factorium (your role changed): "), "{line}");
    assert!(!line.contains('\n') && !line.contains("CLAUDE.md"), "{line}");
    assert!(line.contains("`.claude/skills/device/SKILL.md`, `.claude/skills/xcode/SKILL.md`"), "{line}");
    assert!(line.contains("re-read its core skill"), "{line}");

    // No further change: nothing more.
    assert_eq!(w.tick().await.roles, Vec::<serde_json::Value>::new());
    assert_eq!(role_words(&w).await.len(), 1);

    // Its rules change: it is told of those alone, and its session's rules are written again.
    std::fs::write(w.host.home().join("roles/ios").join(RULES), "You are the ios-app-coder, v2.\n").unwrap();
    let told = w.tick().await.roles;
    assert_eq!(told[0]["changed"], json!(["CLAUDE.md"]), "{told:?}");
    let start = w.data().root().join("role/issues/web-1-1");
    assert!(std::fs::read_to_string(start.join(RULES)).unwrap().ends_with("You are the ios-app-coder, v2.\n"));
    assert_eq!(role_words(&w).await.len(), 2);
    assert_eq!(w.tick().await.roles, Vec::<serde_json::Value>::new());

    // `role_hash` stays the hash the attempt started with.
    let spent = w.app.issue_show("web", 1).await.unwrap()["spent"].clone();
    assert_eq!(spent["attempts"][0]["role_hash"], json!("2b87fcb63ebf6484"), "{spent}");
}

/// The foot of rollmind#58's and #69's workers' screens on 2026-11-23, idle
/// at their prompt with shells and an agent run in the background, and of
/// rollmind#59's, with an agent alone.
const IN_THE_BACKGROUND: [[&str; 3]; 2] = [
    ["❯ ", "⏵⏵ bypass permissions on · 2 shells · ← 1 agent · ↓ to manage", ""],
    ["❯ ", "⏵⏵ bypass permissions on (shift+tab to cycle) · ← 1 agent", ""],
];

/// factorium#281: those workers took word that their role changed as a
/// prompt, a turn of a few seconds Orca's window saw no start of; Claude
/// Code wrote the long line in the block it pastes into. Found in the
/// session file, it was submitted; found only after the look that typed it,
/// it is found on the next look, and not typed again.
#[tokio::test]
async fn word_that_its_role_changed_an_idle_worker_takes_as_a_paste_is_submitted_and_it_works_on() {
    for footer in IN_THE_BACKGROUND {
        let w = World::new();
        w.kit_of(&[CLAUDE]).await;
        let ios = role_at(&w, "ios", "You are the ios-app-coder.\n", "xcode");
        checkout_as(&w, "web", &ios).await;
        w.app.issue_add("web", "Build the app", "body", false, &[]).await.unwrap();
        w.tick().await;
        let wk = w.worker_on("web", 1).await;
        let (handle, cwd) = (wk["terminal"].as_str().unwrap(), wk["worktree"].as_str().unwrap());
        w.set_busy(handle, false, true);
        w.set_screen(handle, &footer);
        std::fs::write(w.host.home().join("roles/ios").join(SKILLS).join("xcode/SKILL.md"), "xcode 2\n").unwrap();
        assert_eq!(w.tick().await.roles.len(), 1, "{footer:?}");
        assert_eq!(role_outcomes(&w, 1).await, vec![json!("missed")], "{footer:?}: not in its session file yet");
        assert_eq!(worker(&w.app).await["status"], "working", "{footer:?}");

        // Its session writes the paste it took.
        let typed = role_words(&w).await.pop().unwrap();
        let pasted = format!("\n\n<pasted_content id=\"571f\">\n{typed}\n</pasted_content id=\"571f\">\n");
        let took = json!({
            "type": "user", "timestamp": NEXT_CENTURY, "cwd": cwd, "isSidechain": false,
            "message": { "role": "user", "content": pasted },
        });
        let file = w.host.home().join(".claude/projects/web/session.jsonl");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, format!("{took}\n")).unwrap();
        let now = std::time::UNIX_EPOCH + std::time::Duration::from_millis(w.app_now() as u64);
        std::fs::File::options().write(true).open(&file).unwrap().set_modified(now).unwrap();
        w.tick().await;
        assert_eq!(role_outcomes(&w, 1).await, vec![json!("submitted")], "{footer:?}");
        assert_eq!((role_words(&w).await.len(), worker(&w.app).await["status"].clone()), (1, json!("working")));
    }
}

/// What became of word that its role changed, in the outbox of the worker on `web#n`.
async fn role_outcomes(w: &World, n: u64) -> Vec<serde_json::Value> {
    let messages = w.app.outbox_of(Some(id(&w.worker_on("web", n).await))).await.unwrap()["messages"].clone();
    let role = messages.as_array().unwrap().iter().filter(|m| m["from"]["kind"] == "role");
    role.map(|m| m["outcome"]["outcome"].clone()).collect()
}

/// factorium#281: word that its role changed changes nothing in a worker's
/// task, so missing it sends the worker to no one; it is typed again on the
/// next look, and once taken, no more.
#[tokio::test]
async fn word_that_its_role_changed_an_unknown_dialog_takes_is_typed_again_on_the_next_look_and_its_worker_works_on() {
    let w = World::new();
    w.kit_of(&[CLAUDE]).await;
    let ios = role_at(&w, "ios", "You are the ios-app-coder.\n", "xcode");
    checkout_as(&w, "web", &ios).await;
    w.app.issue_add("web", "Build the app", "body", false, &[]).await.unwrap();
    w.tick().await;
    let handle = w.worker_on("web", 1).await["terminal"].as_str().unwrap().to_string();
    w.open_dialog(&handle, &["Try the new thing?", "› Yes", "Enter to confirm"]);
    std::fs::write(w.host.home().join("roles/ios").join(SKILLS).join("xcode/SKILL.md"), "xcode 2\n").unwrap();
    assert_eq!(w.tick().await.roles.len(), 1);
    assert_eq!(worker(&w.app).await["status"], "working", "not parked for the watch");
    assert_eq!(role_outcomes(&w, 1).await, vec![json!("missed")]);

    // Still in the dialog: missed again, still working.
    w.tick().await;
    assert_eq!((role_words(&w).await.len(), worker(&w.app).await["status"].clone()), (2, json!("working")));

    // The dialog gone, the next look types it again, and it starts a turn.
    w.set_busy(&handle, false, false);
    w.host.orca.terminals.lock().unwrap().get_mut(&handle).unwrap().dialog = false;
    w.tick().await;
    assert_eq!(role_outcomes(&w, 1).await, vec![json!("submitted")]);
    assert_eq!(worker(&w.app).await["status"], "working");
    w.tick().await;
    assert_eq!(role_words(&w).await.len(), 3, "taken once, typed no more");
}

#[tokio::test]
async fn a_lost_word_whose_wait_the_disk_refuses_fails_and_is_not_dropped() {
    let w = World::new();
    let wk = w.working(CLAUDE, "t").await;
    w.open_dialog(wk["terminal"].as_str().unwrap(), &["Try the new thing?", "› Yes", "Enter to confirm"]);
    w.disk_refuses("WorkerWaits", true);
    let refused = w.app.watch_tell(id(&wk), "look at the FIFO", false).await.unwrap_err();
    assert!(refused.to_string().contains("disk I/O error"), "{refused}");
}

/// factorium#311: a rolesmith sync that rewrote skills every live worker shares held two ticks
/// 28 s and 38 s telling 5 and 7 of them, as the tick waited for every try's outcome and Orca
/// holds a try for a busy agent's whole window. The tick gives each its note and goes on; the
/// typing runs beside the ticks, and each is typed at once, its delivery recorded.
#[tokio::test]
async fn a_role_change_under_seven_busy_workers_adds_no_orca_window_to_the_tick_and_each_is_typed_once() {
    let w = World::new();
    w.kit_of(&[CLAUDE]).await;
    w.app.settings_set(Some("silent_bound"), Some(1_000_000)).await.unwrap();
    // Seven on one checkout: past its default cap of live workers.
    w.app.settings_set(Some("workers_per_checkout"), Some(7)).await.unwrap();
    let ios = role_at(&w, "ios", "You are the ios-app-coder.\n", "xcode");
    checkout_as(&w, "web", &ios).await;
    for n in 1..=7 {
        w.app.issue_add("web", &format!("Build part {n}"), "body", false, &[]).await.unwrap();
        w.tick().await;
    }
    let mut handles = Vec::new();
    for n in 1..=7 {
        let handle = w.worker_on("web", n).await["terminal"].as_str().unwrap().to_string();
        w.set_busy(&handle, true, false);
        handles.push(handle);
    }
    let window = std::time::Duration::from_secs(3);
    *w.host.orca.window.lock().unwrap() = Some(window);

    std::fs::write(w.host.home().join("roles/ios").join(SKILLS).join("xcode/SKILL.md"), "xcode 2\n").unwrap();
    let started = std::time::Instant::now();
    let told = w.tick_alone().await.roles;
    let took = started.elapsed();
    eprintln!("the tick that told 7 busy workers their role changed took {} ms", took.as_millis());
    assert!(took < window, "the tick waited on Orca's window: {took:?}");
    let words: Vec<_> = told.iter().map(|t| t["delivery"].clone()).collect();
    assert_eq!(words, vec![json!("queued"); 7], "each is queued while it is typed: {told:?}");

    // The next tick, while they are typed still, types none of them again, and waits on none.
    let started = std::time::Instant::now();
    w.tick_alone().await;
    assert!(started.elapsed() < window, "{:?}", started.elapsed());
    let started = std::time::Instant::now();
    w.app.typing_ended().await;
    let typed = started.elapsed();
    assert!(typed < window * 2, "all seven at once, one window: {typed:?}");
    for (n, handle) in (1..=7).zip(&handles) {
        assert_eq!(role_outcomes(&w, n).await, vec![json!("queued")], "worker {n}: told once, its delivery recorded");
        assert_eq!(w.terminal(handle).sent.iter().filter(|s| s.contains("your role changed")).count(), 1);
    }
}

/// daemon.log, 2026-11-27 01:59 JST, v0.1.134: a tick spent 20.4 s of 26.6 s watching 8 workers, its screen reads
/// given 5 s each and read at once: the rest was the retry of what their sessions held, typed in
/// the tick, each try waiting out Orca's window for a turn that does not start. Held messages are
/// tried again beside the ticks, as role notes are: the tick watches its workers in about one read.
#[tokio::test]
async fn a_held_message_tried_again_adds_no_orca_window_to_watching_workers() {
    let w = World::new();
    w.kit_of(&[CLAUDE]).await;
    w.app.settings_set(Some("silent_bound"), Some(1_000_000)).await.unwrap();
    w.app.settings_set(Some("workers_per_checkout"), Some(3)).await.unwrap();
    let ios = role_at(&w, "ios", "You are the ios-app-coder.\n", "xcode");
    checkout_as(&w, "web", &ios).await;
    let mut handles = Vec::new();
    for n in 1..=3 {
        w.app.issue_add("web", &format!("Build part {n}"), "body", false, &[]).await.unwrap();
        w.tick().await;
    }
    for n in 1..=3 {
        let handle = w.worker_on("web", n).await["terminal"].as_str().unwrap().to_string();
        w.open_dialog(&handle, &["Try the new thing?", "› Yes", "Enter to confirm"]);
        handles.push(handle);
    }
    let window = std::time::Duration::from_secs(3);
    *w.host.orca.window.lock().unwrap() = Some(window);
    std::fs::write(w.host.home().join("roles/ios").join(SKILLS).join("xcode/SKILL.md"), "xcode 2\n").unwrap();
    assert_eq!(w.tick().await.roles.len(), 3);
    for n in 1..=3 {
        assert_eq!(role_outcomes(&w, n).await, vec![json!("missed")], "worker {n}: in its dialog still");
    }

    let started = std::time::Instant::now();
    w.tick_alone().await;
    let took = started.elapsed();
    eprintln!("the tick that tried 3 missed notes again took {} ms", took.as_millis());
    assert!(took < window, "the tick waited on Orca's window: {took:?}");
    w.app.typing_ended().await;
    for (n, handle) in (1..=3).zip(&handles) {
        let typed = w.terminal(handle).sent.iter().filter(|s| s.contains("your role changed")).count();
        assert_eq!((n, typed), (n, 2), "tried again once, beside the tick");
    }
}

/// A restart ends the process that types beside the ticks: none is due while a role note is
/// typed, or the next daemon would type it again, its outcome never recorded (factorium#311).
#[tokio::test]
async fn no_restart_is_due_while_a_role_note_is_typed_beside_the_ticks() {
    let w = World::new();
    w.kit_of(&[CLAUDE]).await;
    let ios = role_at(&w, "ios", "You are the ios-app-coder.\n", "xcode");
    checkout_as(&w, "web", &ios).await;
    w.app.issue_add("web", "Build the app", "body", false, &[]).await.unwrap();
    w.running_as(&w.app, "factorium");
    w.tick().await;
    w.links_newer("factorium", OPENS);
    let proven = std::time::Instant::now();
    while w.tick().await.restart.is_none() {
        assert!(proven.elapsed() < crate::fixture::STUCK, "the proof ends");
        tokio::time::sleep(crate::fixture::LOOK).await;
    }

    let handle = w.worker_on("web", 1).await["terminal"].as_str().unwrap().to_string();
    w.set_busy(&handle, true, false);
    *w.host.orca.window.lock().unwrap() = Some(std::time::Duration::from_secs(2));
    std::fs::write(w.host.home().join("roles/ios").join(SKILLS).join("xcode/SKILL.md"), "xcode 2\n").unwrap();
    let t = w.tick_alone().await;
    assert_eq!((t.roles.len(), t.restart), (1, None), "typed beside the ticks still");
    w.app.typing_ended().await;
    assert!(w.tick_alone().await.restart.is_some(), "due again once its outcome is recorded");
}

/// factorium#281: on 0.1.98 the step that told 5 workers their role changed
/// took 28.1 s, two of them missed, each waited out a grace after Orca's
/// window. A notice missed waits for the next look instead, and that look
/// is one window too.
#[tokio::test]
async fn a_role_change_two_of_five_workers_miss_is_typed_in_one_window_and_so_is_its_retry() {
    let w = World::new();
    w.kit_of(&[CLAUDE]).await;
    w.app.settings_set(Some("silent_bound"), Some(1_000_000)).await.unwrap();
    let ios = role_at(&w, "ios", "You are the ios-app-coder.\n", "xcode");
    checkout_as(&w, "web", &ios).await;
    let mut handles = Vec::new();
    for n in 1..=5 {
        w.app.issue_add("web", &format!("Build part {n}"), "body", false, &[]).await.unwrap();
        w.tick().await;
    }
    for n in 1..=5 {
        let handle = w.worker_on("web", n).await["terminal"].as_str().unwrap().to_string();
        match n {
            1..=3 => w.set_busy(&handle, true, false),
            _ => w.open_dialog(&handle, &["Try the new thing?", "› Yes", "Enter to confirm"]),
        }
        handles.push(handle);
    }
    let window = std::time::Duration::from_secs(2);
    *w.host.orca.window.lock().unwrap() = Some(window);
    *w.host.sleeps_take.lock().unwrap() = true;
    let bound = window + std::time::Duration::from_secs(2);

    std::fs::write(w.host.home().join("roles/ios").join(SKILLS).join("xcode/SKILL.md"), "xcode 2\n").unwrap();
    let started = std::time::Instant::now();
    assert_eq!(w.tick().await.roles.len(), 5);
    let took = started.elapsed();
    eprintln!("the tick that told 5 workers, 2 missing, and their typing took {} ms", took.as_millis());
    let mut words = Vec::new();
    for n in 1..=5 {
        words.extend(role_outcomes(&w, n).await);
    }
    assert_eq!(words, [json!("queued"), json!("queued"), json!("queued"), json!("missed"), json!("missed")]);
    assert!(took < bound, "a miss held the typing past one window: {took:?}");

    // The next look types the two again, still in their dialogs, in one window.
    let started = std::time::Instant::now();
    w.tick().await;
    let took = started.elapsed();
    eprintln!("the tick that retried 2 missed took {} ms", took.as_millis());
    assert!(took < bound, "a retry held the tick past one window: {took:?}");
    for (n, handle) in (1..=5).zip(&handles) {
        let typed = w.terminal(handle).sent.iter().filter(|s| s.contains("your role changed")).count();
        assert_eq!((n, typed), (n, if n <= 3 { 1 } else { 2 }));
        assert_eq!(w.worker_on("web", n).await["status"], "working", "worker {n}");
    }
}
